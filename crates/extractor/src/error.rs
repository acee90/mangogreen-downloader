use std::fmt;

/// Why no media was found. The text is for logs; the engine words its own messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtractError {
    /// The page has no video, or none that can be recognised.
    NoMedia,
    /// The site is known, but not this kind of page or stream.
    Unsupported(String),
    LoginRequired,
    /// Needs an account with a confirmed age.
    AgeRestricted,
    /// The site takes the request for that of a bot.
    Blocked,
    GeoRestricted,
    /// A broadcast that has not ended.
    Live,
    /// Encrypted in a way that only licensed players can undo.
    Drm,
    /// Deleted, or never there.
    NotFound,
    /// Any other error status.
    Http(u16),
    Network(String),
    /// The answer does not look as expected, usually because the site changed. Names what is
    /// missing.
    SiteChanged(String),
}

pub type Result<T> = std::result::Result<T, ExtractError>;

impl ExtractError {
    /// For use with `ok_or_else` on data that the site is expected to send.
    pub fn missing(what: &str) -> Self {
        Self::SiteChanged(format!("{what} not found"))
    }

    pub(crate) fn from_status(status: u16) -> Self {
        match status {
            401 => Self::LoginRequired,
            404 | 410 => Self::NotFound,
            451 => Self::GeoRestricted,
            _ => Self::Http(status),
        }
    }
}

impl fmt::Display for ExtractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoMedia => f.write_str("no media on the page"),
            Self::Unsupported(what) => write!(f, "not supported: {what}"),
            Self::LoginRequired => f.write_str("login required"),
            Self::AgeRestricted => f.write_str("age confirmation required"),
            Self::Blocked => f.write_str("blocked as a bot"),
            Self::GeoRestricted => f.write_str("not available in this region"),
            Self::Live => f.write_str("live broadcast"),
            Self::Drm => f.write_str("protected by DRM"),
            Self::NotFound => f.write_str("media not found"),
            Self::Http(status) => write!(f, "HTTP {status}"),
            Self::Network(e) => write!(f, "network error: {e}"),
            Self::SiteChanged(what) => write!(f, "unexpected answer from the site: {what}"),
        }
    }
}

impl std::error::Error for ExtractError {}
