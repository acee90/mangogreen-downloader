//! Finds downloadable media streams behind web page URLs.
//!
//! [`find`] picks the [`Extractor`] for a URL, [`ANY_PAGE`] tries its luck with all others, and
//! the extractor returns a [`MediaInfo`]. All network access goes through the caller's
//! [`HttpClient`], so tests answer with saved responses.
//!
//! To add a site, write one file in `src/sites/`, list it in `src/sites/mod.rs`, and record in
//! `PORTED.toml` which yt-dlp file it follows.
//! `tests/example.rs` shows a complete extractor.
//!
//! This crate must not depend on the engine, so that it can move to its own repository later.

mod context;
pub mod dash;
mod error;
pub mod hls;
mod http;
mod model;
pub mod page;
mod sites;
#[cfg(test)]
mod testing;

pub use context::{Context, Page};
pub use error::{ExtractError, Result};
pub use http::{HttpClient, Method, Request, Response};
pub use model::{Codec, Format, MediaInfo, Protocol};
pub use sites::{ANY_PAGE, find};

use async_trait::async_trait;
use url::Url;

/// One website, or a family that shares its pages.
#[async_trait]
pub trait Extractor: Send + Sync {
    /// Whether the URL belongs to this extractor. Must be cheap and must not use the network.
    fn matches(&self, url: &Url) -> bool;

    async fn extract(&self, ctx: &Context<'_>, url: &Url) -> Result<MediaInfo>;

    /// An address on the website whose login `extract` uses. Differs from the URL's own website
    /// for short links and old domains.
    fn login_page(&self, url: &Url) -> Url {
        url.clone()
    }
}
