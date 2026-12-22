//! Linux trusted roots: the system root store plus the bundled webpki roots.

use std::sync::Arc;

use horon_agent_platform_api::tls;
use rustls::client::danger::ServerCertVerifier;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::CertificateDer;
use rustls::{Error, RootCertStore};

/// Trust the system roots, the bundled webpki roots, and `extra_roots`.
///
/// Production passes no extra roots. Tests inject a private CA here to prove
/// that a root outside the bundled webpki set is accepted once the system
/// store provides it.
pub(crate) fn server_verifier(
    extra_roots: Vec<CertificateDer<'static>>,
    provider: Arc<CryptoProvider>,
) -> Result<Arc<dyn ServerCertVerifier>, Error> {
    tls::webpki_verifier(root_store(extra_roots), provider)
}

/// webpki's bundled anchors plus everything the system store provides.
///
/// Certificates the store hands over that rustls cannot parse are skipped:
/// they cannot be used as anchors either way, and a single malformed file must
/// not cost the process every other root.
fn root_store(extra_roots: Vec<CertificateDer<'static>>) -> RootCertStore {
    let mut roots: RootCertStore = webpki_roots::TLS_SERVER_ROOTS.iter().cloned().collect();
    let system = rustls_native_certs::load_native_certs();
    roots.add_parsable_certificates(system.certs);
    roots.add_parsable_certificates(extra_roots);
    roots
}
