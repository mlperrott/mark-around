//! Fetching a remote image, once the user has allowed it (PRD 4.3).
//!
//! Nothing here runs before consent: the store asks for a remote image
//! only for a Document whose remote images the user allowed, so no DNS
//! lookup or connection happens before then. A fetch sends no cookies
//! (ureq is built without them) and no referrer, takes at most
//! `TIMEOUT`, follows a few redirects, and reads at most `MAX_BYTES`.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// The most bytes read for one remote image.
pub(crate) const MAX_BYTES: u64 = 20 * 1024 * 1024;
/// The longest a fetch may take, connecting included.
pub(crate) const TIMEOUT: Duration = Duration::from_secs(20);

/// Gets a URL's bytes. A trait so tests can see that nothing is fetched.
pub(crate) trait Fetch: Send + Sync {
    fn get(&self, url: &str) -> Result<Vec<u8>, String>;
}

/// The real fetcher: ureq over rustls, trusting the system's roots.
pub(crate) struct Http;

/// The TLS crypto: aws-lc-rs, with post-quantum key exchange.
fn crypto_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::aws_lc_rs::default_provider()
}

fn agent() -> Result<&'static ureq::Agent, String> {
    static AGENT: OnceLock<Result<ureq::Agent, String>> = OnceLock::new();
    AGENT
        .get_or_init(|| {
            let roots = rustls_native_certs::load_native_certs();
            if roots.certs.is_empty() {
                return Err("No trusted certificates found on this system".into());
            }
            let certs: Vec<_> = roots
                .certs
                .iter()
                .map(|c| ureq::tls::Certificate::from_der(c.as_ref()).to_owned())
                .collect();
            let tls = ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::Rustls)
                .root_certs(ureq::tls::RootCerts::new_with_certs(&certs))
                .unversioned_rustls_crypto_provider(Arc::new(crypto_provider()))
                .build();
            let config = ureq::Agent::config_builder()
                .tls_config(tls)
                .timeout_global(Some(TIMEOUT))
                .max_redirects(5)
                .user_agent("MarkAround")
                .build();
            Ok(config.new_agent())
        })
        .as_ref()
        .map_err(Clone::clone)
}

impl Fetch for Http {
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        let mut resp = agent()?.get(url).call().map_err(|e| e.to_string())?;
        resp.body_mut()
            .with_config()
            .limit(MAX_BYTES)
            .read_to_vec()
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ureq builds its rustls config on the first HTTPS connection and
    // panics if the provider lacks a TLS version: check it offline here,
    // so a feature change fails this test, not a user's first fetch.
    #[test]
    fn the_crypto_provider_builds_the_config_ureq_will() {
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(crypto_provider()))
            .with_protocol_versions(rustls::ALL_VERSIONS);
        assert!(config.is_ok(), "{config:?}");
    }
}
