//! Reads a website's cookies from the Firefox on this computer.

use std::fmt;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use reqwest::header::HeaderValue;
use rusqlite::{Connection, OpenFlags};
use url::Url;

/// Why there are no cookies. The `Display` text is shown in the UI and never holds a cookie.
#[derive(Debug, PartialEq, Eq)]
pub enum CookieError {
    NoProfile,
    /// Firefox has no cookies for the website.
    None,
    Unreadable(String),
}

impl fmt::Display for CookieError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoProfile => f.write_str(
                "Firefox 프로필을 찾지 못했습니다. 다른 위치에 있으면 FIREFOX_DIR로 지정하세요.",
            ),
            Self::None => f.write_str("Firefox에 이 사이트의 쿠키가 없습니다."),
            Self::Unreadable(e) => write!(f, "Firefox 쿠키를 읽지 못했습니다: {e}"),
        }
    }
}

impl From<std::io::Error> for CookieError {
    fn from(e: std::io::Error) -> Self {
        Self::Unreadable(e.to_string())
    }
}

impl From<rusqlite::Error> for CookieError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Unreadable(e.to_string())
    }
}

struct Cookie {
    name: String,
    value: String,
    /// Starts with a dot if subdomains get the cookie too.
    host: String,
    path: String,
    secure: bool,
}

impl Cookie {
    fn fits(&self, url: &Url) -> bool {
        let host = url.host_str().unwrap_or("");
        let host_fits = match self.host.strip_prefix('.') {
            Some(domain) => is_within(host, domain),
            None => host == self.host,
        };
        let path_fits = url.path().strip_prefix(&self.path).is_some_and(|rest| {
            rest.is_empty() || self.path.ends_with('/') || rest.starts_with('/')
        });
        host_fits && path_fits && (url.scheme() == "https" || !self.secure)
    }
}

/// The cookies of one website.
pub struct Jar {
    cookies: Vec<Cookie>,
    /// The page is encrypted, so its cookies must be too, whatever address it names.
    secure: bool,
    used: AtomicBool,
}

impl fmt::Debug for Jar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Jar({} cookies)", self.cookies.len())
    }
}

impl Jar {
    fn new(cookies: Vec<Cookie>, page: &Url) -> Self {
        Self {
            cookies,
            secure: page.scheme() == "https",
            used: AtomicBool::new(false),
        }
    }

    /// The `Cookie` header that Firefox would send.
    pub fn header(&self, url: &Url) -> Option<HeaderValue> {
        if self.secure && url.scheme() != "https" {
            return None;
        }
        let fitting = self.cookies.iter().filter(|cookie| cookie.fits(url));
        let pairs: Vec<String> = fitting
            .map(|cookie| format!("{}={}", cookie.name, cookie.value))
            .filter(|pair| HeaderValue::from_str(pair).is_ok())
            .collect();
        if pairs.is_empty() {
            return None;
        }
        let mut header = HeaderValue::from_str(&pairs.join("; ")).ok()?;
        header.set_sensitive(true);
        self.used.store(true, Ordering::Relaxed);
        Some(header)
    }

    /// Whether a request has carried any of the cookies.
    pub fn was_used(&self) -> bool {
        self.used.load(Ordering::Relaxed)
    }
}

/// Reads the cookies of the page's website, such as `naver.com` for `chzzk.naver.com`, and of no
/// other. Blocks.
pub fn cookies_for(page: &Url) -> Result<Jar, CookieError> {
    let database = find_database(&roots())?;
    let site = website(page);
    let cookies = read(&database, &site, &std::env::temp_dir())?;
    Ok(Jar::new(cookies, page))
}

/// Whether there is a profile that can be read.
pub fn check() -> Result<(), CookieError> {
    std::fs::File::open(find_database(&roots())?)?;
    Ok(())
}

fn website(page: &Url) -> String {
    let host = page.host_str().unwrap_or("");
    if page.domain().is_none() {
        return host.to_string();
    }
    let mut site = host;
    while let Some((_, parent)) = site.split_once('.') {
        if crate::net::is_public_suffix(parent) {
            break;
        }
        site = parent;
    }
    site.to_string()
}

fn is_within(host: &str, domain: &str) -> bool {
    host.strip_suffix(domain)
        .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

/// Where Firefox keeps its profiles on Linux.
fn roots() -> Vec<PathBuf> {
    let var = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    if let Some(dir) = var("FIREFOX_DIR") {
        return vec![PathBuf::from(dir)];
    }
    let Some(home) = var("HOME").map(PathBuf::from) else {
        return Vec::new();
    };
    let config = var("XDG_CONFIG_HOME").map_or_else(|| home.join(".config"), PathBuf::from);
    let mut roots = vec![config.join("mozilla/firefox")];
    roots.extend(
        [
            ".mozilla/firefox",
            "snap/firefox/common/.mozilla/firefox",
            ".var/app/org.mozilla.firefox/config/mozilla/firefox",
            ".var/app/org.mozilla.firefox/.mozilla/firefox",
        ]
        .map(|dir| home.join(dir)),
    );
    roots
}

fn wal_of(database: &Path) -> PathBuf {
    database.with_extension("sqlite-wal")
}

/// The database of the profile that was used last. A root can also be a profile itself.
fn find_database(roots: &[PathBuf]) -> Result<PathBuf, CookieError> {
    let mut denied = None;
    let mut profiles = roots.to_vec();
    for root in roots {
        match std::fs::read_dir(root) {
            Ok(entries) => profiles.extend(entries.flatten().map(|entry| entry.path())),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => denied = Some(e),
            Err(_) => {}
        }
    }
    let modified = |path: &Path| path.metadata().and_then(|meta| meta.modified()).ok();
    let newest = profiles
        .into_iter()
        .map(|profile| profile.join("cookies.sqlite"))
        .filter_map(|database| {
            // New cookies are in the second file at first.
            let time = modified(&database)?.max(modified(&wal_of(&database)).unwrap_or(UNIX_EPOCH));
            Some((time, database))
        })
        .max();
    match (newest, denied) {
        (Some((_, database)), _) => Ok(database),
        (None, Some(e)) => Err(e.into()),
        (None, None) => Err(CookieError::NoProfile),
    }
}

/// A folder that only this user can open, removed with everything in it.
struct PrivateDir(PathBuf);

impl PrivateDir {
    fn new(parent: &Path) -> std::io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!(
            "mangogreen-cookies-{}-{:x}-{id}",
            std::process::id(),
            crate::models::now_nanos()
        );
        let path = parent.join(name);
        std::fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
}

impl Drop for PrivateDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A running Firefox locks its database, so a copy is read.
fn copy(database: &Path, dir: &Path) -> Result<PathBuf, CookieError> {
    let target = dir.join("cookies.sqlite");
    let wal = wal_of(database);
    let state = |path: &Path| {
        let meta = path.metadata().ok()?;
        Some((meta.len(), meta.modified().ok()?))
    };
    for _ in 0..5 {
        let before = (state(database), state(&wal));
        std::fs::copy(database, &target)?;
        let _ = std::fs::remove_file(wal_of(&target));
        if before.1.is_some() {
            std::fs::copy(&wal, wal_of(&target))?;
        }
        // The two files only belong together if Firefox did not write in between.
        if before == (state(database), state(&wal)) {
            return Ok(target);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Err(CookieError::Unreadable(
        "Firefox가 계속 쿠키를 저장하고 있습니다. 잠시 후 다시 시도하세요.".to_string(),
    ))
}

fn read(database: &Path, site: &str, temp: &Path) -> Result<Vec<Cookie>, CookieError> {
    let dir = PrivateDir::new(temp)?;
    let copy = copy(database, &dir.0)?;
    let db = Connection::open_with_flags(copy, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs() as i64);
    // Firefox 142 changed the expiry from seconds to milliseconds.
    let now = if version >= 16 { now * 1000 } else { now };

    // Other origin attributes belong to container tabs or to websites embedded in others.
    let mut query = db.prepare(
        "SELECT name, value, host, path, isSecure FROM moz_cookies
         WHERE originAttributes = '' AND expiry > ?1
         ORDER BY length(path) DESC, creationTime",
    )?;
    let rows = query.query_map([now], |row| {
        Ok(Cookie {
            name: row.get(0)?,
            value: row.get(1)?,
            host: row.get(2)?,
            path: row.get(3)?,
            secure: row.get(4)?,
        })
    })?;
    let mut cookies = Vec::new();
    for cookie in rows {
        let cookie = cookie?;
        let host = cookie.host.strip_prefix('.').unwrap_or(&cookie.host);
        // Firefox accepts no cookies for a whole country's domain such as `.co.kr`, so one of a
        // parent domain belongs to the website, though `website` could not tell.
        let of_parent = cookie.host.starts_with('.') && is_within(site, host);
        if is_within(host, site) || of_parent {
            cookies.push(cookie);
        }
    }
    if cookies.is_empty() {
        return Err(CookieError::None);
    }
    Ok(cookies)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A profile like Firefox's. The connection stays open, as in a running browser, so that
    /// the cookies are only in the write-ahead log.
    pub fn profile(root: &Path, version: i64, cookies: &[(&str, &str, &str, &str)]) -> Connection {
        let profile = root.join("abc.default-release");
        std::fs::create_dir_all(&profile).unwrap();
        let db = Connection::open(profile.join("cookies.sqlite")).unwrap();
        let unit = if version >= 16 { 1000 } else { 1 };
        db.execute_batch(&format!(
            "PRAGMA journal_mode = WAL;
             PRAGMA user_version = {version};
             CREATE TABLE moz_cookies (id INTEGER PRIMARY KEY, originAttributes TEXT NOT NULL
                DEFAULT '', name TEXT, value TEXT, host TEXT, path TEXT, expiry INTEGER,
                lastAccessed INTEGER, creationTime INTEGER, isSecure INTEGER, isHttpOnly INTEGER);
             PRAGMA wal_checkpoint(TRUNCATE);"
        ))
        .unwrap();
        for (host, path, name, attributes) in cookies {
            let expiry = if name.starts_with("old") {
                1_000_000_000
            } else {
                4_000_000_000_i64
            };
            db.execute(
                "INSERT INTO moz_cookies (originAttributes, name, value, host, path, expiry,
                    creationTime, isSecure) VALUES (?1, ?2, 'v', ?3, ?4, ?5, 0, ?6)",
                (
                    attributes,
                    name,
                    host,
                    path,
                    expiry * unit,
                    name.ends_with("_secure"),
                ),
            )
            .unwrap();
        }
        db
    }

    pub fn jar(host: &str) -> Jar {
        let cookie = Cookie {
            name: "sid".to_string(),
            value: "firefox-secret".to_string(),
            host: host.to_string(),
            path: "/".to_string(),
            secure: false,
        };
        Jar::new(vec![cookie], &url("http://page.example/"))
    }

    fn url(url: &str) -> Url {
        Url::parse(url).unwrap()
    }

    #[test]
    fn a_websites_cookies_are_read_while_firefox_runs() {
        for version in [15, 17] {
            let root = PrivateDir::new(&std::env::temp_dir()).unwrap();
            let temp = root.0.join("temp");
            std::fs::create_dir(&temp).unwrap();
            let _firefox = profile(
                &root.0,
                version,
                &[
                    (".naver.com", "/", "all", ""),
                    (".naver.com", "/", "all_secure", ""),
                    ("chzzk.naver.com", "/live", "live", ""),
                    ("www.naver.com", "/", "www", ""),
                    (".naver.com", "/", "old", ""),
                    (".naver.com", "/", "container", "^userContextId=1"),
                    (".evilnaver.com", "/", "evil", ""),
                    (".other.com", "/", "other", ""),
                    (".tf1.fr", "/", "short", ""),
                ],
            );
            let database = find_database(std::slice::from_ref(&root.0)).unwrap();
            let load = |page: &str| {
                let page = url(page);
                Jar::new(read(&database, &website(&page), &temp).unwrap(), &page)
            };
            let jar = load("https://chzzk.naver.com/1");
            let header = |address| {
                jar.header(&url(address))
                    .map(|v| v.to_str().unwrap().to_owned())
            };

            assert_eq!(jar.cookies.len(), 4, "version {version}");
            assert!(!jar.was_used());
            assert_eq!(header("https://other.com/"), None);
            assert_eq!(header("https://evilnaver.com/"), None);
            assert!(!jar.was_used());
            assert_eq!(
                header("https://chzzk.naver.com/live/1").unwrap(),
                "live=v; all=v; all_secure=v"
            );
            assert_eq!(
                header("https://chzzk.naver.com/lively").unwrap(),
                "all=v; all_secure=v"
            );
            assert_eq!(header("http://api.naver.com/"), None);
            let insecure = load("http://www.naver.com/");
            assert_eq!(
                insecure.header(&url("http://api.naver.com/")).unwrap(),
                "all=v"
            );
            // Too short a name to be recognised as a website's.
            let short = load("https://www.tf1.fr/1");
            assert_eq!(
                short.header(&url("https://www.tf1.fr/1")).unwrap(),
                "short=v"
            );
            assert!(jar.was_used());

            assert_eq!(
                read(&database, "none.com", &temp).err(),
                Some(CookieError::None)
            );
            // Nothing is left behind.
            assert_eq!(std::fs::read_dir(&temp).unwrap().count(), 0);
        }
    }

    #[test]
    fn the_profile_used_last_is_found() {
        let root = PrivateDir::new(&std::env::temp_dir()).unwrap();
        assert_eq!(
            find_database(&[root.0.clone(), root.0.join("missing")]),
            Err(CookieError::NoProfile)
        );
        let at = |name: &str, seconds| {
            std::fs::create_dir_all(root.0.join(name)).unwrap();
            for file in ["cookies.sqlite", "cookies.sqlite-wal"] {
                let file = std::fs::File::create(root.0.join(name).join(file)).unwrap();
                let time = UNIX_EPOCH + std::time::Duration::from_secs(seconds);
                file.set_modified(time).unwrap();
            }
        };
        at("a", 100);
        at("b", 200);
        at("c", 50);
        let expected = root.0.join("b/cookies.sqlite");
        assert_eq!(
            find_database(std::slice::from_ref(&root.0)),
            Ok(expected.clone())
        );
        assert_eq!(find_database(&[root.0.join("b")]), Ok(expected));
    }

    #[test]
    fn a_website_is_its_registered_name() {
        for (page, site) in [
            ("https://chzzk.naver.com/1", "naver.com"),
            ("https://vod.sooplive.co.kr/1", "sooplive.co.kr"),
            ("https://x.com/1", "x.com"),
            ("https://co.kr/1", "co.kr"),
            ("http://10.0.0.1/1", "10.0.0.1"),
        ] {
            assert_eq!(website(&url(page)), site);
        }
    }
}
