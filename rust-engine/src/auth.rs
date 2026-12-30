//! The optional password of the engine.
//!
//! A successful login gets a token, which the web page keeps as a cookie and the extension sends
//! as `Authorization: Bearer`. It is made from the password and a random key in the state folder,
//! so it outlives a restart and stops working once the password is changed.

use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::env::VarError;
use std::fmt;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const COOKIE: &str = "mangogreen_login";
pub const MIN_PASSWORD_CHARS: usize = 8;
const MAX_FAILURES: u32 = 5;
const LOCKED_FOR: Duration = Duration::from_secs(60);
/// The page itself shows the login form, and `/version` tells that one is needed.
const OPEN_PATHS: [&str; 4] = ["/", "/icon.svg", "/version", "/login"];

/// Never printed, also not as part of the configuration.
#[derive(Clone, Default)]
pub struct Password(String);

impl Password {
    #[cfg(test)]
    pub fn new(text: &str) -> Self {
        Self(text.to_string())
    }

    pub fn from_env() -> Self {
        match std::env::var("MANGOGREEN_PASSWORD") {
            Ok(text) => Self(text),
            Err(VarError::NotPresent) => Self::default(),
            // Must not end up as an engine without a password.
            Err(VarError::NotUnicode(_)) => {
                eprintln!("MANGOGREEN_PASSWORD를 읽을 수 없습니다. UTF-8로 적으세요.");
                std::process::exit(1);
            }
        }
    }

    pub fn is_set(&self) -> bool {
        !self.0.is_empty()
    }

    pub fn is_too_short(&self) -> bool {
        self.is_set() && self.0.chars().count() < MIN_PASSWORD_CHARS
    }

    pub fn reveal(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.is_set() { "(set)" } else { "(none)" })
    }
}

pub struct Auth {
    password: Password,
    key: hmac::Key,
    /// Failed attempts and the time of the last one, for each device.
    failures: Mutex<HashMap<IpAddr, (u32, Instant)>>,
}

impl Auth {
    pub fn new(password: Password, state_dir: &Path) -> Self {
        let secret = if password.is_set() {
            stored_key(state_dir)
        } else {
            [0; 32]
        };
        Self {
            password,
            key: hmac::Key::new(hmac::HMAC_SHA256, &secret),
            failures: Mutex::default(),
        }
    }

    pub fn is_on(&self) -> bool {
        self.password.is_set()
    }

    fn token(&self) -> String {
        hex(hmac::sign(&self.key, self.password.0.as_bytes()).as_ref())
    }

    pub fn allows(&self, headers: &HeaderMap) -> bool {
        let valid = |token: &str| {
            from_hex(token).is_some_and(|tag| {
                hmac::verify(&self.key, self.password.0.as_bytes(), &tag).is_ok()
            })
        };
        !self.is_on() || tokens(headers).any(valid)
    }

    /// The token, or the seconds to wait if this device has failed too often.
    fn login(&self, password: &str, device: IpAddr) -> Result<String, Option<u64>> {
        let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        failures.retain(|_, (_, last)| last.elapsed() < LOCKED_FOR);
        if let Some((count, last)) = failures.get(&device)
            && *count >= MAX_FAILURES
        {
            let left = LOCKED_FOR.saturating_sub(last.elapsed());
            return Err(Some(left.as_secs() + 1));
        }
        // Compares in constant time, whatever the lengths are.
        let expected = hmac::sign(&self.key, self.password.0.as_bytes());
        if hmac::verify(&self.key, password.as_bytes(), expected.as_ref()).is_ok() {
            failures.remove(&device);
            return Ok(self.token());
        }
        let entry = failures.entry(device).or_insert((0, Instant::now()));
        *entry = (entry.0 + 1, Instant::now());
        Err(None)
    }
}

fn tokens(headers: &HeaderMap) -> impl Iterator<Item = &str> {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok()?.strip_prefix("Bearer "));
    let cookies = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|cookie| cookie.trim().strip_prefix(COOKIE)?.strip_prefix('='));
    bearer.into_iter().chain(cookies)
}

/// Everyone would be logged out at each start if the key could not be saved, but it is still safe.
fn stored_key(state_dir: &Path) -> [u8; 32] {
    let path = state_dir.join("login_key");
    if let Some(key) = std::fs::read(&path)
        .ok()
        .and_then(|raw| raw.try_into().ok())
    {
        return key;
    }
    let mut key = [0; 32];
    SystemRandom::new()
        .fill(&mut key)
        .expect("random numbers from the system");
    if let Err(e) = save_key(&path, &key) {
        tracing::warn!("Failed to save {}: {e}", path.display());
    }
    key
}

fn save_key(path: &Path, key: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Created anew, so that nobody who had an old file open can read it.
    let _ = std::fs::remove_file(path);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(key)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..32)
        .map(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok())
        .collect()
}

pub async fn require_login(
    State(auth): State<Arc<Auth>>,
    request: Request,
    next: Next,
) -> Response {
    if auth.allows(request.headers()) || OPEN_PATHS.contains(&request.uri().path()) {
        return next.run(request).await;
    }
    refuse(StatusCode::UNAUTHORIZED, "로그인이 필요합니다.")
}

fn refuse(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "status": "error", "msg": msg }))).into_response()
}

#[derive(Deserialize)]
pub struct LoginRequest {
    password: String,
    /// For programs that keep no cookies.
    #[serde(default)]
    want_token: bool,
}

pub async fn post_login(
    State(auth): State<Arc<Auth>>,
    client: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(req): Json<LoginRequest>,
) -> Response {
    if !auth.is_on() {
        return Json(json!({ "status": "ok" })).into_response();
    }
    let device = client.map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), |client| {
        device_of(client.0.0.ip())
    });
    let token = match auth.login(&req.password, device) {
        Ok(token) => token,
        Err(None) => {
            tracing::warn!("Failed login from {device}");
            return refuse(StatusCode::UNAUTHORIZED, "비밀번호가 다릅니다.");
        }
        Err(Some(seconds)) => {
            let msg = format!("여러 번 틀려서 잠시 막았습니다. {seconds}초 뒤에 다시 시도하세요.");
            return refuse(StatusCode::TOO_MANY_REQUESTS, &msg);
        }
    };
    if req.want_token {
        return Json(json!({ "status": "ok", "token": token })).into_response();
    }
    let year = 365 * 24 * 60 * 60;
    with_cookie(&headers, &token, year)
}

/// Only forgets the login in this browser. Changing the password ends all of them.
pub async fn post_logout(headers: HeaderMap) -> Response {
    with_cookie(&headers, "", 0)
}

fn with_cookie(headers: &HeaderMap, token: &str, max_age: u32) -> Response {
    let https = headers
        .get(header::ORIGIN)
        .is_some_and(|origin| origin.as_bytes().starts_with(b"https://"));
    let secure = if https { "; Secure" } else { "" };
    let cookie =
        format!("{COOKIE}={token}; Path=/; Max-Age={max_age}; HttpOnly; SameSite=Strict{secure}");
    let mut response = Json(json!({ "status": "ok" })).into_response();
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
}

/// One device can use any address of its IPv6 network.
fn device_of(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(ip) => IpAddr::V6((ip.to_bits() >> 64 << 64).into()),
        ip => ip,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("mangogreen-auth-{name}-{}", std::process::id()))
    }

    fn bearer(token: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        let value = format!("Bearer {token}").parse().unwrap();
        headers.insert(header::AUTHORIZATION, value);
        headers
    }

    #[test]
    fn a_login_lasts_until_the_password_changes() {
        let dir = dir("token");
        let home = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let auth = Auth::new(Password::new("correct horse"), &dir);
        assert!(!auth.allows(&HeaderMap::new()));
        assert_eq!(auth.login("wrong", home), Err(None));
        let token = auth.login("correct horse", home).unwrap();
        assert!(auth.allows(&bearer(&token)));
        assert!(!auth.allows(&bearer(&"0".repeat(64))));
        assert!(!auth.allows(&bearer("correct horse")));
        let mut cookie = HeaderMap::new();
        let value = format!("a=b; {COOKIE}={token}").parse().unwrap();
        cookie.insert(header::COOKIE, value);
        assert!(auth.allows(&cookie));

        let restarted = Auth::new(Password::new("correct horse"), &dir);
        assert!(restarted.allows(&bearer(&token)));
        let changed = Auth::new(Password::new("another password"), &dir);
        assert!(!changed.allows(&bearer(&token)));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let key = std::fs::metadata(dir.join("login_key")).unwrap();
            assert_eq!(key.permissions().mode() & 0o777, 0o600);
        }
        std::fs::remove_dir_all(&dir).unwrap();

        assert!(Auth::new(Password::default(), &dir).allows(&HeaderMap::new()));
        assert!(!dir.exists());
    }

    #[test]
    fn too_many_wrong_passwords_lock_only_that_device() {
        let dir = dir("lock");
        let auth = Auth::new(Password::new("correct horse"), &dir);
        let [guesser, other] = [[192, 168, 0, 9], [192, 168, 0, 2]].map(IpAddr::from);
        for _ in 0..MAX_FAILURES {
            assert_eq!(auth.login("guess", guesser), Err(None));
        }
        let locked = auth.login("correct horse", guesser);
        assert!(matches!(locked, Err(Some(1..=60))), "{locked:?}");
        assert!(auth.login("correct horse", other).is_ok());
        std::fs::remove_dir_all(&dir).unwrap();

        let same = ["2001:db8::1", "2001:db8::2"].map(|ip| device_of(ip.parse().unwrap()));
        assert_eq!(same[0], same[1]);
        let mapped = device_of("::ffff:192.168.0.9".parse().unwrap());
        assert_eq!(mapped, guesser);
    }

    #[test]
    fn the_password_is_not_printed() {
        let password = Password::new("secret");
        assert_eq!(format!("{password:?}"), "(set)");
        assert!(password.is_too_short());
        assert!(!Password::default().is_too_short());
        assert!(!Password::new("여덟글자비밀번호").is_too_short());
    }
}
