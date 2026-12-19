use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use rand::RngCore;
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

pub fn sha(s: &str) -> String {
    hex::encode(Sha256::digest(s.as_bytes()))
}

/// Hash a human-chosen admin password with Argon2id (unique 128-bit random salt).
pub fn hash_password(pw: &str) -> String {
    let mut salt_bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut salt_bytes);
    let salt = SaltString::encode_b64(&salt_bytes).expect("argon2 salt");
    Argon2::default()
        .hash_password(pw.as_bytes(), &salt)
        .expect("argon2 hash")
        .to_string()
}

/// Verify an admin password against an Argon2id PHC string (or legacy unsalted SHA-256 hex).
pub fn verify_password(pw: &str, stored: &str) -> bool {
    if stored.starts_with("$argon2") {
        PasswordHash::new(stored)
            .ok()
            .map(|h| Argon2::default().verify_password(pw.as_bytes(), &h).is_ok())
            .unwrap_or(false)
    } else {
        safe_eq(&sha(pw), stored)
    }
}

/// `n` random bytes as hex.
pub fn rid(n: usize) -> String {
    let mut b = vec![0u8; n];
    rand::thread_rng().fill_bytes(&mut b);
    hex::encode(b)
}

/// Constant-time string comparison (compares SHA-256 digests).
pub fn safe_eq(a: &str, b: &str) -> bool {
    let x = Sha256::digest(a.as_bytes());
    let y = Sha256::digest(b.as_bytes());
    let mut d = 0u8;
    for (p, q) in x.iter().zip(y.iter()) {
        d |= p ^ q;
    }
    d == 0
}

/// `YYYY-MM-DD` (UTC) for a unix-ms timestamp.
pub fn day_key(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    // civil-from-days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

#[macro_export]
macro_rules! info {
    ($($a:tt)*) => { println!("[info] {}", format!($($a)*)) };
}
#[macro_export]
macro_rules! warn {
    ($($a:tt)*) => { eprintln!("[warn] {}", format!($($a)*)) };
}

pub fn env_or(name: &str, default: &str) -> String {
    std::env::var(name).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| default.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn day_key_utc_epoch_and_leap_day() {
        assert_eq!(day_key(0), "1970-01-01");
        // 2024-02-29T12:00:00Z = 1709208000000 ms
        assert_eq!(day_key(1_709_208_000_000), "2024-02-29");
        // 2026-12-18T00:00:00Z = 1797552000000 ms
        assert_eq!(day_key(1_797_552_000_000), "2026-12-18");
    }

    #[test]
    fn safe_eq_and_passwords() {
        assert!(safe_eq("secret-token", "secret-token"));
        assert!(!safe_eq("secret-token", "secret-tokeN"));
        assert!(!safe_eq("short", "much-longer"));

        let h1 = hash_password("hunter2-password");
        let h2 = hash_password("hunter2-password");
        assert!(h1.starts_with("$argon2id$"));
        assert_ne!(h1, h2, "each Argon2id hash must use a unique random salt");
        assert!(verify_password("hunter2-password", &h1));
        assert!(!verify_password("wrong-password", &h1));

        // Legacy SHA-256 hex compatibility
        let legacy = sha("legacy-pw");
        assert!(verify_password("legacy-pw", &legacy));
        assert!(!verify_password("nope", &legacy));
    }
}
