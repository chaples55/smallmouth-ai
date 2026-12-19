# smaLLMouth

One URL, one model name (`smaLLMouth`). Each request goes to the first **ready** inference server in your priority order, and when none is ready the router answers *in chat* ("No server is up right now") instead of failing.

Two separate Rust services plus a SolidJS dashboard, all talking over a small HTTP control API:

| Piece | Where | What it does |
|---|---|---|
| **router** | `crates/router` → `smallmouth-router` | The data path. OpenAI/Anthropic-compatible proxy on `:8000`, readiness probing, failover, usage stats, HA sync. Control API on `:8002` (bearer token). |
| **dashboard** | `crates/dashboard` → `smallmouth-dashboard` | Serves the UI on `:8001`, handles login (session cookie) and forwards authenticated calls to the router's control API. Knows nothing about routing. |
| **web** | `web/` (SolidJS + Vite + TS) | The management UI. Built to static files that the dashboard serves. |
| **api-types** | `crates/api-types` | The control-API contract. `ts-rs` generates the TypeScript types in `web/src/generated/` (committed), so the UI and router stay in lockstep. |

The dashboard can be restarted or updated without touching a single in-flight request, and vice versa.

## Routing rules

- A server is **ready** when `/v1/models` lists a model and `/health` is not a 5xx (401/403 = auth failed; servers without `/v1/models` fall back to `/health` 200). The served model id is discovered, never configured.
- First ready server in order wins; a user can have their own order (servers not listed are excluded for that user).
- `429` = busy → wait on the same server (backoff up to `busyWaitMs`) instead of skipping it.
- Connect error / 502 / 503 / 504 before the first byte → next server. Mid-stream failures are not retried (the client already got bytes).
- Nothing ready → a normal-looking assistant reply with the configured message (chat completions, completions, Anthropic `/v1/messages`, `/v1/responses`; streamed or not). Other paths get a 503 JSON error.
- The request's `model` is replaced with what the backend serves, and the response's `model` is rewritten to the public name. In `server-default` reasoning mode the client's reasoning/thinking params are stripped so each server runs at its own (max) default.

## High availability

Two nodes, one virtual IP (keepalived, unicast VRRP). The primary owns the config; the replica mirrors it every 5 s from `/ha/export` (sync token) and takes over the VIP if the primary's router fails. A replica refuses edits (409) until you press **Promote**. Both nodes answer with the same keys, so the VIP can move at any time.

Both nodes start as `BACKUP` with `nopreempt`, so the VIP only moves on failure or a planned handoff — never automatically in the middle of a stream.

## Updating without cutting streams

Releases live in `/opt/smallmouth/releases/<version>/`. The router has two systemd slots (`smallmouth-router@a`, `@b`). An update:

1. starts the idle slot with the new release; it binds the API port with `SO_REUSEPORT`, probes every backend, and only then signals `READY` (`Type=notify`),
2. stops the old slot — it stops accepting new connections, hands config/stats ownership to the new process, and **keeps running until its last in-flight stream finishes**,
3. the new process takes over the control port and reloads state from disk.

New connections land on the new process from the moment it is ready; running streams are never touched. If anything fails the previous release keeps serving (`sm-node rollback` goes back).

```sh
node tools/rollout.ts package                     # build a release tarball in dist/
node tools/rollout.ts update --wait-quiet 120     # replica first, then primary; waits for a quiet window (up to 120 s) per node
node tools/rollout.ts status
node tools/rollout.ts rollback
node tools/rollout.ts handoff                     # move the VIP to the other node, only inside a quiet window
```

`deploy/nodes.example.json` describes the nodes (copy it to `deploy/nodes.json`). Set `PVE_PASSWORD` to use plink/pscp instead of ssh/scp.

## Build

```sh
npm ci                                                       # installs JS/TS workspace deps (including web/)
cargo build --release                                        # router + dashboard
cargo test -p api-types                                      # regenerates web/src/generated/*.ts
npm run build:web                                            # builds web/dist
npm run typecheck                                            # checks tests/, tools/, and web/
cargo zigbuild --release --target x86_64-unknown-linux-musl  # static Linux binaries (cargo install cargo-zigbuild)
```

Windows with MSVC: run inside a `vcvars64` shell and keep `CARGO_TARGET_DIR` short if the project path is long.

## Tests & local playground

Black-box tests written in TypeScript against the real binaries (Node ≥ 24 runs them directly; `npm run build:tests` compiles them for older Node):

```sh
npm test                 # routing, failover, readiness, fallback replies, users/keys, stats
npm run test:ha          # replica sync, read-only replica, promote
npm run test:hotswap     # Linux only: two processes share the API port, SIGTERM drains a live stream
npm run demo             # local playground: router + dashboard + two mock backends
```

Set `CARGO_TARGET_DIR` (or `ROUTER_BIN` / `DASH_BIN`) so the tests find the binaries.

## Installing a node (Proxmox LXC)

On a Proxmox host, with a release tarball from `tools/rollout.ts package`:

```sh
sh deploy/create-ct.sh 201 10.0.0.21 smallmouth-<ver>.tar.gz primary 10.0.0.22 10.0.0.50
sh deploy/create-ct.sh 202 10.0.0.22 smallmouth-<ver>.tar.gz replica 10.0.0.21 10.0.0.50 <sync token>
```

First-run credentials (admin password, owner key, sync token) are written to `/var/lib/smallmouth/first-run.txt` — store them and delete the file. Expose only the router's `:8000` (e.g. through a reverse proxy or Cloudflare tunnel); keep `:8001` and `:8002` on your private network.

Environment (`/etc/smallmouth/router.env`): `DATA_DIR`, `API_HOST`/`API_PORT` (`0.0.0.0:8000`), `CONTROL_HOST`/`CONTROL_PORT` (`127.0.0.1:8002` default, `0.0.0.0:8002` for HA sync), `CONTROL_TOKEN`, `ADMIN_PASSWORD` (optional override), and for a replica `HA_ROLE`, `HA_PEER`, `HA_TOKEN`. Dashboard: `DASH_HOST`/`DASH_PORT` (`8001`), `ROUTER_CONTROL`, `WEB_DIR`.

## License

Free for personal and non-commercial use under the **PolyForm Noncommercial License 1.0.0** (`PolyForm-Noncommercial-1.0.0`) — see [LICENSE](LICENSE). Commercial use is not permitted without a separate license.

Required Notice: Copyright smaLLMouth Contributors (https://github.com/chaples55/smallmouth-ai)
