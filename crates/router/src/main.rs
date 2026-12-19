//! smaLLMouth router — public API on :8000, private control API on :8002.
//!
//! Zero-downtime updates: a new process binds the same API port with SO_REUSEPORT (after its first probes
//! finished), reports READY, and the old process is then told to stop. The old one stops accepting, lets its
//! in-flight streams finish, and exits. Only one process at a time owns the control port and the on-disk state.

use axum::serve::ListenerExt;
use axum::Router;
use smallmouth_router::state::App;
use smallmouth_router::util::env_or;
use smallmouth_router::{config, control, ha, info, probe, proxy, stats, warn};
use socket2::{Domain, Protocol, Socket, Type};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::Notify;

fn bind(addr: &str, reuse_port: bool) -> std::io::Result<TcpListener> {
    let sa: SocketAddr = addr.parse().map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("bad address {addr}: {e}")))?;
    let s = Socket::new(Domain::for_address(sa), Type::STREAM, Some(Protocol::TCP))?;
    #[cfg(unix)]
    {
        s.set_reuse_address(true)?;
        if reuse_port {
            s.set_reuse_port(true)?;
        }
    }
    #[cfg(not(unix))]
    let _ = reuse_port;
    s.set_nonblocking(true)?;
    s.bind(&sa.into())?;
    s.listen(1024)?;
    TcpListener::from_std(s.into())
}

/// systemd readiness (Type=notify). No-op outside systemd.
fn notify(msg: &str) {
    #[cfg(target_os = "linux")]
    {
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::net::{SocketAddr as UnixAddr, UnixDatagram};
        let Ok(path) = std::env::var("NOTIFY_SOCKET") else { return };
        let Ok(sock) = UnixDatagram::unbound() else { return };
        let r = if let Some(name) = path.strip_prefix('@') {
            UnixAddr::from_abstract_name(name.as_bytes()).and_then(|a| sock.send_to_addr(msg.as_bytes(), &a))
        } else {
            sock.send_to(msg.as_bytes(), &path)
        };
        if let Err(e) = r {
            warn!("sd_notify failed: {e}");
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = msg;
}

async fn wait_for_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
        let mut int = signal(SignalKind::interrupt()).expect("SIGINT handler");
        tokio::select! { _ = term.recv() => {}, _ = int.recv() => {} }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // when run from <...>/releases/<label>/ the label (e.g. 0.1.0-20261218-1420) is the version we report
    let version = std::env::current_exe()
        .ok()
        .and_then(|p| p.canonicalize().ok())
        .and_then(|p| {
            let dir = p.parent()?;
            (dir.parent()?.file_name()? == "releases").then(|| dir.file_name().map(|n| n.to_string_lossy().into_owned())).flatten()
        })
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    if args.iter().any(|a| a == "--version") {
        println!("smallmouth-router {version}");
        return;
    }
    let data_dir = PathBuf::from(env_or("DATA_DIR", "./data"));
    if args.iter().any(|a| a == "--check") {
        // pre-flight for the rollout tool: can this binary read the live config?
        match config::load_from_disk(&data_dir) {
            Some(c) => println!("config ok: {} servers, {} users, rev {}", c.backends.len(), c.users.len(), c.rev),
            None => {
                eprintln!("config.json missing or unreadable in {}", data_dir.display());
                std::process::exit(1);
            }
        }
        return;
    }

    let api_addr = format!("{}:{}", env_or("API_HOST", "0.0.0.0"), env_or("API_PORT", "8000"));
    let ctl_addr = format!("{}:{}", env_or("CONTROL_HOST", "127.0.0.1"), env_or("CONTROL_PORT", "8002"));

    let cfg = config::load_or_init(&data_dir);
    let app = App::new(data_dir.clone(), cfg, version.clone());
    info!("smallmouth-router {version} starting (pid {})", std::process::id());

    let stop_ctl = Arc::new(Notify::new());
    let stop_api = Arc::new(Notify::new());

    // control port: whoever holds it owns config + stats on disk. A hot-swapped successor keeps retrying until the old one lets go.
    let ctl_task = {
        let (app, stop) = (app.clone(), stop_ctl.clone());
        tokio::spawn(async move {
            let l = loop {
                if app.draining.load(Ordering::Relaxed) {
                    return;
                }
                match bind(&ctl_addr, false) {
                    Ok(l) => break l,
                    Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
                }
            };
            // take over the shared state from whoever owned it before us
            if let Some(c) = config::load_from_disk(&app.data_dir) {
                app.replace(c);
            }
            app.stats.lock().unwrap().reload_on_acquire(&app.data_dir);
            app.owner.store(true, Ordering::Relaxed);
            info!("control API on {ctl_addr} — this process now owns config and stats");
            let s = stop.clone();
            let r = axum::serve(l, control::router(app.clone())).with_graceful_shutdown(async move { s.notified().await });
            if let Err(e) = r.await {
                warn!("control server stopped: {e}");
            }
        })
    };

    // periodic stats flush (owner only, non-blocking, skips disk write when idle)
    {
        let app = app.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(10)).await;
                if app.owner.load(Ordering::Relaxed) {
                    stats::flush_owner_async(&app.stats, app.data_dir.clone()).await;
                }
            }
        });
    }
    ha::start(app.clone());
    probe::start(app.clone());
    probe::warm_up(&app, Duration::from_millis(6000)).await;

    // public API — SO_REUSEPORT lets an old and a new process share the port during an update
    let listener = match bind(&api_addr, true) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("cannot bind API {api_addr}: {e}");
            std::process::exit(1);
        }
    };
    let listener = listener.tap_io(|tcp| {
        let _ = tcp.set_nodelay(true);
    });
    let api = Router::new().fallback(proxy::handle).with_state(app.clone());
    let api_task = {
        let s = stop_api.clone();
        tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, api).with_graceful_shutdown(async move { s.notified().await }).await {
                warn!("API server stopped: {e}");
            }
        })
    };
    info!("API listening on {api_addr}");
    notify("READY=1\nSTATUS=serving");

    wait_for_signal().await;
    info!("stop requested — draining");
    notify("STOPPING=1");
    app.draining.store(true, Ordering::Relaxed);

    // 1. hand the shared state to whoever comes next, release the control port
    if app.owner.swap(false, Ordering::Relaxed) {
        app.stats.lock().unwrap().flush_owner(&app.data_dir);
    }
    stop_ctl.notify_one();
    let _ = tokio::time::timeout(Duration::from_secs(5), ctl_task).await;

    // 2. stop accepting; keep serving the streams that are already running until they finish
    stop_api.notify_one();
    let mut tick = tokio::time::interval(Duration::from_secs(30));
    tokio::pin!(api_task);
    loop {
        tokio::select! {
            _ = &mut api_task => break,
            _ = tick.tick() => info!("draining: {} request(s) still running", app.inflight.load(Ordering::Relaxed)),
        }
    }

    // 3. whatever was counted after the hand-off goes to the late file for the next owner to absorb
    app.stats.lock().unwrap().flush_late(&app.data_dir);
    info!("drained — bye");
}
