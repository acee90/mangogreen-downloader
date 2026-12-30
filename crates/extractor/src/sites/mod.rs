//! The supported websites, one file each.

use url::Url;

use crate::Extractor;

static SITES: &[&dyn Extractor] = &[];

/// The extractor for the URL, or `None` if the site is not supported.
pub fn find(url: &Url) -> Option<&'static dyn Extractor> {
    SITES.iter().copied().find(|site| site.matches(url))
}
