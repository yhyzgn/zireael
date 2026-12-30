use std::collections::HashMap;
use std::time::{Duration, Instant};

use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const TEMP_ALPHABET: &[u8] = b"23456789abcdefghjkmnpqrstuvwxyz";
const TEMP_PASSWORD_LEN: usize = 6;
pub const MIN_FIXED_PASSWORD_LEN: usize = 6;
const MAX_FAILURES_BEFORE_LOCKOUT: u32 = 5;
const LOCKOUT_DURATION: Duration = Duration::from_secs(30);

/// Generates a 6-character random temporary password free of ambiguous characters (`0/O/1/I/l`).
pub fn generate_temp_password() -> String {
    let mut raw = [0u8; TEMP_PASSWORD_LEN];
    rand::rngs::OsRng.fill_bytes(&mut raw);
    let mut out = String::with_capacity(TEMP_PASSWORD_LEN);
    for b in raw {
        let idx = (b as usize) % TEMP_ALPHABET.len();
        out.push(TEMP_ALPHABET[idx] as char);
    }
    out
}

/// Generates a 9-digit readable device ID (e.g. `482917305`) for new installations.
pub fn generate_device_id() -> String {
    let mut raw = [0u8; 4];
    rand::rngs::OsRng.fill_bytes(&mut raw);
    let n = (u32::from_le_bytes(raw) % 900_000_000) + 100_000_000;
    n.to_string()
}

/// Formats a 9-digit numeric ID as `482 917 305` for display; passes non-9-digit IDs through.
pub fn format_device_id(id: &str) -> String {
    let trimmed = id.trim();
    if trimmed.len() == 9 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        format!("{} {} {}", &trimmed[0..3], &trimmed[3..6], &trimmed[6..9])
    } else {
        trimmed.to_owned()
    }
}

/// Normalizes user-entered ID by stripping spaces/hyphens for 9-digit numeric IDs while preserving
/// custom alphanumeric IDs (like `sr-fedora-host`).
pub fn normalize_device_id(raw: &str) -> String {
    let compact: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.len() == 9 && compact.bytes().all(|b| b.is_ascii_digit()) {
        compact
    } else {
        raw.trim().to_owned()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixedPasswordHash {
    pub salt_hex: String,
    pub hash_hex: String,
}

impl FixedPasswordHash {
    pub fn from_plaintext(password: &str) -> Result<Self, &'static str> {
        let pw = password.trim();
        if pw.len() < MIN_FIXED_PASSWORD_LEN {
            return Err("固定密码至少需要 6 位字符");
        }
        let mut salt = [0u8; 16];
        rand::rngs::OsRng.fill_bytes(&mut salt);
        let digest = hash_with_salt(&salt, pw.as_bytes());
        Ok(Self {
            salt_hex: hex::encode(salt),
            hash_hex: hex::encode(digest),
        })
    }

    pub fn verify(&self, password: &str) -> bool {
        let Ok(salt) = hex::decode(&self.salt_hex) else {
            return false;
        };
        let Ok(expected) = hex::decode(&self.hash_hex) else {
            return false;
        };
        if salt.len() != 16 || expected.len() != 32 {
            return false;
        }
        let got = hash_with_salt(&salt, password.trim().as_bytes());
        constant_time_eq(&got, &expected)
    }
}

fn hash_with_salt(salt: &[u8], password: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"starrift-pw-v1:");
    h.update(salt);
    h.update(b":");
    h.update(password);
    let mut cur: [u8; 32] = h.finalize().into();
    // Lightweight key stretching (4096 rounds of SHA-256) to resist offline brute-force while
    // completing in <1 ms on desktop CPUs.
    for _ in 0..4096 {
        let mut r = Sha256::new();
        r.update(salt);
        r.update(cur);
        cur = r.finalize().into();
    }
    cur
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let max_len = a.len().max(b.len());
    let mut diff = a.len() ^ b.len();
    for i in 0..max_len {
        let ba = a.get(i).copied().unwrap_or(0);
        let bb = b.get(i).copied().unwrap_or(0);
        diff |= usize::from(ba ^ bb);
    }
    diff == 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthMatchedKind {
    TemporaryPassword,
    FixedPassword,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthReject {
    NoPasswordConfigured,
    WrongPassword,
    LockedOut { remaining_secs: u64 },
}

impl AuthReject {
    pub fn message(&self) -> String {
        match self {
            Self::NoPasswordConfigured => "目标设备未启用临时密码或固定密码".into(),
            Self::WrongPassword => "访问密码错误".into(),
            Self::LockedOut { remaining_secs } => {
                format!("密码连续错误次数过多，请 {remaining_secs} 秒后重试")
            }
        }
    }
}

#[derive(Default)]
pub struct AuthAttemptGuard {
    failures: HashMap<String, (u32, Option<Instant>)>,
}

impl AuthAttemptGuard {
    pub fn verify(
        &mut self,
        peer_key: &str,
        provided_password: &str,
        temp_password: Option<&str>,
        fixed_password: Option<&FixedPasswordHash>,
    ) -> Result<AuthMatchedKind, AuthReject> {
        let now = Instant::now();
        if let Some((_, Some(until))) = self.failures.get(peer_key) {
            if now < *until {
                return Err(AuthReject::LockedOut {
                    remaining_secs: until.duration_since(now).as_secs().max(1),
                });
            }
        }

        let has_temp = temp_password.is_some_and(|s| !s.is_empty());
        let has_fixed = fixed_password.is_some();
        if !has_temp && !has_fixed {
            return Err(AuthReject::NoPasswordConfigured);
        }

        let provided = provided_password.trim();
        if !provided.is_empty() {
            if let Some(temp) = temp_password.filter(|s| !s.is_empty()) {
                if constant_time_eq(provided.as_bytes(), temp.as_bytes()) {
                    self.failures.remove(peer_key);
                    return Ok(AuthMatchedKind::TemporaryPassword);
                }
            }
            if let Some(fixed) = fixed_password {
                if fixed.verify(provided) {
                    self.failures.remove(peer_key);
                    return Ok(AuthMatchedKind::FixedPassword);
                }
            }
        }

        let entry = self.failures.entry(peer_key.to_owned()).or_insert((0, None));
        entry.0 = entry.0.saturating_add(1);
        if entry.0 >= MAX_FAILURES_BEFORE_LOCKOUT {
            entry.0 = 0;
            entry.1 = Some(now + LOCKOUT_DURATION);
            return Err(AuthReject::LockedOut {
                remaining_secs: LOCKOUT_DURATION.as_secs(),
            });
        }
        Err(AuthReject::WrongPassword)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_readable_temp_password_and_device_id() {
        let pw = generate_temp_password();
        assert_eq!(pw.len(), 6);
        assert!(pw.bytes().all(|b| TEMP_ALPHABET.contains(&b)));

        let id = generate_device_id();
        assert_eq!(id.len(), 9);
        assert_eq!(format_device_id("482917305"), "482 917 305");
        assert_eq!(normalize_device_id("482 917 305"), "482917305");
        assert_eq!(normalize_device_id("sr-fedora-host"), "sr-fedora-host");
    }

    #[test]
    fn verifies_temp_and_fixed_passwords_and_locks_after_five_failures() {
        let fixed = FixedPasswordHash::from_plaintext("my-secret-99").unwrap();
        assert!(FixedPasswordHash::from_plaintext("123").is_err());

        let mut guard = AuthAttemptGuard::default();
        assert_eq!(
            guard.verify("peer-1", "abc234", Some("abc234"), Some(&fixed)),
            Ok(AuthMatchedKind::TemporaryPassword)
        );
        assert_eq!(
            guard.verify("peer-1", "my-secret-99", Some("abc234"), Some(&fixed)),
            Ok(AuthMatchedKind::FixedPassword)
        );

        for _ in 0..4 {
            assert_eq!(
                guard.verify("peer-2", "wrong", Some("abc234"), Some(&fixed)),
                Err(AuthReject::WrongPassword)
            );
        }
        assert!(matches!(
            guard.verify("peer-2", "wrong", Some("abc234"), Some(&fixed)),
            Err(AuthReject::LockedOut { .. })
        ));
        // Even correct password is rejected while locked out.
        assert!(matches!(
            guard.verify("peer-2", "abc234", Some("abc234"), Some(&fixed)),
            Err(AuthReject::LockedOut { .. })
        ));
    }
}
