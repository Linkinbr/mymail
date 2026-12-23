//! The HTTP clients the app shares between requests.

use super::tls;
use std::sync::OnceLock;

/// What the app calls itself in HTTP requests.
pub(crate) const USER_AGENT: &str = concat!("Flectar-Mail/", env!("CARGO_PKG_VERSION"));

/// An HTTP client that requests share, built for the first of them.
pub struct SharedClient {
    build: fn(reqwest::ClientBuilder) -> reqwest::ClientBuilder,
    client: OnceLock<reqwest::Client>,
}

impl SharedClient {
    /// `build` sets what the app's builder leaves out, such as timeouts.
    pub const fn new(build: fn(reqwest::ClientBuilder) -> reqwest::ClientBuilder) -> Self {
        Self {
            build,
            client: OnceLock::new(),
        }
    }

    pub fn get(&self) -> reqwest::Result<reqwest::Client> {
        if let Some(client) = self.client.get() {
            return Ok(client.clone());
        }
        let client = (self.build)(tls::client_builder()).build()?;
        Ok(self.client.get_or_init(|| client).clone())
    }
}
