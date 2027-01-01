use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use std::{
    env,
    time::{SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;

const COOKIE_NAME: &str = "pertisk_kos_scaler_session";
const SESSION_TTL_SECS: u64 = 12 * 60 * 60;

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Clone)]
pub struct AuthConfig {
    pub enabled: bool,
    pub username: String,
    password: String,
    secret: Vec<u8>,
}

impl AuthConfig {
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            username: String::new(),
            password: String::new(),
            secret: Vec::new(),
        }
    }

    pub fn from_env() -> Self {
        let username = env_nonempty("PERTISK_KOS_SCALER_AUTH_USERNAME").unwrap_or_default();
        let password = env_nonempty("PERTISK_KOS_SCALER_AUTH_PASSWORD").unwrap_or_default();
        if username.is_empty() || password.is_empty() {
            return Self::disabled();
        }
        let secret = env_nonempty("PERTISK_KOS_SCALER_AUTH_SECRET")
            .unwrap_or_else(|| password.clone())
            .into_bytes();
        Self {
            enabled: true,
            username,
            password,
            secret,
        }
    }

    #[cfg(test)]
    pub fn for_test(username: &str, password: &str, secret: &str) -> Self {
        Self {
            enabled: true,
            username: username.to_owned(),
            password: password.to_owned(),
            secret: secret.as_bytes().to_vec(),
        }
    }

    pub fn credentials_match(&self, username: &str, password: &str) -> bool {
        digest_eq(&self.username, username) && digest_eq(&self.password, password)
    }

    pub fn issue_cookie(&self, secure: bool) -> String {
        let expires = now_secs() + SESSION_TTL_SECS;
        let token = self.sign(expires);
        format!(
            "{COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={SESSION_TTL_SECS}{}",
            secure_attr(secure)
        )
    }

    pub fn clear_cookie(secure: bool) -> String {
        format!(
            "{COOKIE_NAME}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0{}",
            secure_attr(secure)
        )
    }

    pub fn cookie_valid(&self, cookie_header: Option<&str>) -> bool {
        let Some(header) = cookie_header else {
            return false;
        };
        let Some(token) = cookie_value(header, COOKIE_NAME) else {
            return false;
        };
        self.verify(&token)
    }

    fn sign(&self, expires: u64) -> String {
        let payload = format!("{}|{expires}", self.username);
        let mac = hmac_hex(&self.secret, payload.as_bytes());
        format!("{expires}.{mac}")
    }

    fn verify(&self, token: &str) -> bool {
        let Some((expires_raw, mac)) = token.split_once('.') else {
            return false;
        };
        let Ok(expires) = expires_raw.parse::<u64>() else {
            return false;
        };
        if expires < now_secs() {
            return false;
        }
        let expected = self.sign(expires);
        digest_eq(&expected, token) && digest_eq(mac, expected.split_once('.').unwrap().1)
    }
}

fn secure_attr(secure: bool) -> &'static str {
    if secure { "; Secure" } else { "" }
}

pub fn request_is_https(forwarded_proto: Option<&str>) -> bool {
    forwarded_proto
        .and_then(|value| value.split(',').next())
        .map(str::trim)
        .is_some_and(|value| value.eq_ignore_ascii_case("https"))
}

fn env_nonempty(key: &str) -> Option<String> {
    env::var(key)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn digest_eq(left: &str, right: &str) -> bool {
    let left = Sha256::digest(left.as_bytes());
    let right = Sha256::digest(right.as_bytes());
    bool::from(left.ct_eq(&right))
}

fn hmac_hex(secret: &[u8], payload: &[u8]) -> String {
    let mut mac = HmacSha256::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(payload);
    hex_encode(&mac.finalize().into_bytes())
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn cookie_value(header: &str, name: &str) -> Option<String> {
    header.split(';').find_map(|part| {
        let part = part.trim();
        let (key, value) = part.split_once('=')?;
        (key == name).then(|| value.to_owned())
    })
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_credentials_are_accepted() {
        let auth = AuthConfig::for_test("admin", "secret", "signing");
        assert!(auth.credentials_match("admin", "secret"));
        assert!(!auth.credentials_match("admin", "wrong"));
        assert!(!auth.credentials_match("other", "secret"));
    }

    #[test]
    fn issued_cookie_round_trips() {
        let auth = AuthConfig::for_test("admin", "secret", "signing");
        let cookie = auth.issue_cookie(false);
        let header = cookie.split(';').next().unwrap();
        assert!(auth.cookie_valid(Some(header)));
        assert!(!cookie.contains("Secure"));
        assert!(auth.issue_cookie(true).contains("; Secure"));
        assert!(!auth.cookie_valid(Some("pertisk_kos_scaler_session=1.deadbeef")));
        assert!(!auth.cookie_valid(None));
    }

    #[test]
    fn detects_https_from_forwarded_proto() {
        assert!(request_is_https(Some("https")));
        assert!(request_is_https(Some("https,http")));
        assert!(!request_is_https(Some("http")));
        assert!(!request_is_https(None));
    }
}
