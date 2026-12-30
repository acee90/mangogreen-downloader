use mangogreen_extractor::ExtractError;
use reqwest::StatusCode;
use std::fmt;

use crate::net::InternalAddress;

/// Why a download failed. The `Display` text is what the UI shows, so all wording lives here.
#[derive(Debug)]
pub enum DownloadError {
    InvalidUrl(String),
    /// A web page in which no video was found.
    WebPage,
    Http(StatusCode),
    /// The connection failed, timed out or broke off.
    Network(String),
    /// A page or playlist that never ends.
    TooLarge,
    /// A website pointed to the local network.
    InternalAddress,
    Extract(ExtractError),
    NoPlayableStream,
    EmptyPlaylist,
    LiveUnsupported,
    /// Carries the playlist's encryption method.
    EncryptionUnsupported(String),
    /// The key has the wrong size or does not fit the data.
    Decrypt,
    Io(&'static str, std::io::Error),
    FfmpegMissing,
    Ffmpeg(String),
    /// What went wrong without a login, and why Firefox's did not help.
    LoginFailed(Box<DownloadError>, String),
}

pub type Result<T> = std::result::Result<T, DownloadError>;

impl DownloadError {
    /// Whether a login may help. Many websites hide that they want one.
    pub fn may_need_login(&self) -> bool {
        match self {
            Self::WebPage => true,
            Self::Http(status) => matches!(status.as_u16(), 401 | 403 | 404),
            Self::Extract(e) => matches!(
                e,
                ExtractError::LoginRequired
                    | ExtractError::AgeRestricted
                    | ExtractError::Blocked
                    | ExtractError::NotFound
                    | ExtractError::SiteChanged(_)
            ),
            _ => false,
        }
    }

    /// Whether the same request may succeed when it is repeated.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Network(_) => true,
            Self::Http(status) => {
                status.is_server_error() || matches!(status.as_u16(), 408 | 425 | 429)
            }
            _ => false,
        }
    }
}

impl From<ExtractError> for DownloadError {
    fn from(e: ExtractError) -> Self {
        match e {
            ExtractError::Http(status) => {
                StatusCode::from_u16(status).map_or(Self::Extract(e), Self::Http)
            }
            ExtractError::Network(e) => Self::Network(e),
            ExtractError::NoMedia => Self::WebPage,
            ExtractError::Live => Self::LiveUnsupported,
            ExtractError::Drm => Self::EncryptionUnsupported("DRM".to_string()),
            e => Self::Extract(e),
        }
    }
}

impl From<reqwest::Error> for DownloadError {
    fn from(e: reqwest::Error) -> Self {
        // Stream URLs often carry access tokens, so they stay out of messages and history.
        let e = e.without_url();
        let mut text = e.to_string();
        let mut source = std::error::Error::source(&e);
        while let Some(cause) = source {
            if cause.is::<InternalAddress>() {
                return Self::InternalAddress;
            }
            text = cause.to_string();
            source = cause.source();
        }
        Self::Network(text)
    }
}

impl fmt::Display for DownloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl(e) => write!(f, "잘못된 URL: {e}"),
            Self::WebPage => f.write_str(
                "이 페이지에서 받을 수 있는 영상을 찾지 못했습니다. 브라우저 확장이 감지한 스트림 주소를 사용하세요.",
            ),
            Self::Http(status) => {
                let hint = match status.as_u16() {
                    401 | 403 => {
                        "접근이 거부되었습니다. 로그인이 필요하거나 주소가 만료되었을 수 있습니다."
                    }
                    404 | 410 => "영상을 찾을 수 없습니다. 삭제되었거나 주소가 만료되었습니다.",
                    451 => "이 지역에서는 볼 수 없는 영상입니다.",
                    429 => "요청이 너무 많아 서버가 거부했습니다. 잠시 후 다시 시도하세요.",
                    500..=599 => "서버에 문제가 있습니다. 잠시 후 다시 시도하세요.",
                    _ => "서버가 요청을 거부했습니다.",
                };
                write!(f, "{hint} (HTTP {})", status.as_u16())
            }
            Self::Network(e) => write!(f, "연결 실패: {e}"),
            Self::TooLarge => f.write_str("서버의 응답이 너무 큽니다."),
            Self::InternalAddress => {
                f.write_str("내부망 주소라서 연결하지 않았습니다.")
            }
            Self::Extract(e) => match e {
                ExtractError::LoginRequired => {
                    f.write_str("로그인이 필요하거나 볼 권한이 없는 영상입니다.")
                }
                ExtractError::AgeRestricted => {
                    f.write_str("연령 확인이 필요한 영상이라 받을 수 없습니다.")
                }
                ExtractError::Blocked => f.write_str(
                    "사이트가 자동 접속으로 보고 막았습니다. 잠시 후 다시 시도하세요. VPN이나 서버에서는 계속 막힐 수 있습니다.",
                ),
                ExtractError::GeoRestricted => f.write_str("이 지역에서는 볼 수 없는 영상입니다."),
                ExtractError::NotFound => {
                    f.write_str("영상을 찾을 수 없습니다. 삭제되었거나 주소가 잘못되었습니다.")
                }
                ExtractError::Unsupported(what) => {
                    write!(f, "이 사이트에서 아직 지원하지 않는 형식입니다 ({what}).")
                }
                ExtractError::SiteChanged(what) => write!(
                    f,
                    "페이지를 분석하지 못했습니다. 사이트 구조가 바뀌었을 수 있습니다 ({what})."
                ),
                // Converted to other errors above.
                ExtractError::Http(_)
                | ExtractError::Network(_)
                | ExtractError::NoMedia
                | ExtractError::Live
                | ExtractError::Drm => write!(f, "{e}"),
            },
            Self::NoPlayableStream => f.write_str("재생 가능한 영상을 찾지 못했습니다."),
            Self::EmptyPlaylist => f.write_str("HLS 세그먼트가 비어 있습니다."),
            Self::LiveUnsupported => f.write_str(
                "진행 중인 라이브 방송은 지원하지 않습니다. 방송이 끝난 뒤 다시보기를 받으세요.",
            ),
            Self::EncryptionUnsupported(method) => {
                write!(f, "지원하지 않는 암호화 방식의 스트림입니다 ({method}).")
            }
            Self::Decrypt => {
                f.write_str("AES-128 복호화 실패: 키가 맞지 않거나 데이터가 잘렸습니다.")
            }
            Self::Io(what, e) => write!(f, "{what} 실패: {e}"),
            Self::FfmpegMissing => f.write_str(
                "ffmpeg을 찾을 수 없습니다. rust-engine/build-ffmpeg.sh를 실행하세요.",
            ),
            Self::Ffmpeg(e) => write!(f, "ffmpeg 병합 실패: {e}"),
            Self::LoginFailed(e, note) => write!(f, "{e} {note}"),
        }
    }
}
