//! Linux TLS client configuration: the system root store, read once, plus the
//! bundled webpki roots.

use std::sync::Arc;

use horon_agent_platform_api::log::{PlatformLogLevel as Level, log as report};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::CertificateDer;
use rustls::{ClientConfig, RootCertStore};

/// Protocol order the client offers: HTTP/2 first, HTTP/1.1 as the fallback.
const ALPN_PROTOCOLS: [&[u8]; 2] = [b"h2", b"http/1.1"];

/// The process-wide configuration built on first use.
///
/// `rustls-native-certs` reads the system store exactly once, here, because
/// every later call returns the cached geometry.
pub(crate) fn client_config() -> Arc<ClientConfig> {
    match build(Vec::new()) {
        Ok(config) => Arc::new(config),
        // The configuration could not be built from the system roots. The
        // fallback is the documented union built again from the same sources
        // plus the bundled webpki anchors, so it never narrows or widens what
        // the process accepts on a machine whose store is readable.
        Err(error) => {
            report(
                Level::Warn,
                &format!(
                    "[tls] the system root store could not be attached ({error}); rebuilding from the bundled roots"
                ),
            );
            Arc::new(bundled_roots_only())
        }
    }
}

/// Build a configuration that trusts the system roots, the bundled webpki
/// roots, and `extra_roots`.
///
/// Production passes no extra roots. Tests inject a private CA here to prove
/// that a root outside the bundled webpki set is accepted once the system
/// store provides it.
pub(crate) fn build(extra_roots: Vec<CertificateDer<'static>>) -> Result<ClientConfig, rustls::Error> {
    let provider = provider();
    let roots = root_store(extra_roots);
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = alpn();
    Ok(config)
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

fn alpn() -> Vec<Vec<u8>> {
    ALPN_PROTOCOLS.iter().map(|protocol| protocol.to_vec()).collect()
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

/// The trust set built without the failed step above.
///
/// The provider is named here instead of taken from the process default, so a
/// library process (the SDK, the harness bridge) that never ran the binary's
/// `main` gets a configuration rather than a panic. Version selection is the
/// only step left that can reject it, and it depends solely on that provider;
/// if it ever does, the provider is installed as the process default and
/// rustls's own builder finishes the configuration, which is then the only
/// construction that can still produce one.
fn bundled_roots_only() -> ClientConfig {
    let provider = provider();
    let roots = root_store(Vec::new());
    match ClientConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions() {
        Ok(versions) => {
            let mut config = versions.with_root_certificates(roots).with_no_client_auth();
            config.alpn_protocols = alpn();
            config
        }
        Err(error) => {
            report(
                Level::Error,
                &format!("[tls] no protocol version is usable with this crypto provider ({error})"),
            );
            drop(provider.as_ref().clone().install_default());
            let mut config = ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth();
            config.alpn_protocols = alpn();
            config
        }
    }
}
