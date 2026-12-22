//! The TLS client configuration the adapters share, around the one part that
//! differs between operating systems: the verifier that knows the trusted roots.

use std::sync::{Arc, OnceLock};

use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error, RootCertStore, SignatureScheme};

use crate::log::{PlatformLogLevel as Level, log as report};

/// Protocol order the client offers: HTTP/2 first, HTTP/1.1 as the fallback.
const ALPN_PROTOCOLS: [&[u8]; 2] = [b"h2", b"http/1.1"];

/// The crypto provider every configuration names explicitly.
///
/// It is named instead of taken from the process default, so a library process
/// (the SDK, the harness bridge) that never ran the binary's `main` gets a
/// configuration rather than a panic.
pub fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// Build the client configuration around `verifier`.
///
/// Version selection is the only step that can reject it, and it depends solely
/// on the provider; if it ever does, the provider is installed as the process
/// default and rustls's own builder finishes the configuration, which is then
/// the only construction that can still produce one.
pub fn client_config(verifier: Arc<dyn ServerCertVerifier>, provider: Arc<CryptoProvider>) -> ClientConfig {
    let builder = match ClientConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions() {
        Ok(builder) => builder,
        Err(error) => {
            report(
                Level::Error,
                &format!("[tls] no protocol version is usable with this crypto provider ({error})"),
            );
            drop(provider.as_ref().clone().install_default());
            ClientConfig::builder()
        }
    };
    let mut config = builder
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    config.alpn_protocols = ALPN_PROTOCOLS.iter().map(|protocol| protocol.to_vec()).collect();
    config
}

/// Check server certificates against `roots` with rustls's own verifier.
pub fn webpki_verifier(
    roots: RootCertStore,
    provider: Arc<CryptoProvider>,
) -> Result<Arc<dyn ServerCertVerifier>, Error> {
    match WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider).build() {
        Ok(verifier) => Ok(verifier),
        Err(error) => Err(Error::General(format!("cannot build a certificate verifier: {error}"))),
    }
}

/// Loads the trusted roots of one operating system.
pub type LoadVerifier = fn(Arc<CryptoProvider>) -> Result<Arc<dyn ServerCertVerifier>, Error>;

/// A verifier that loads the trusted roots when a server first has to prove
/// itself.
///
/// Loading them means parsing some three hundred certificates, or handing each
/// one to the operating system, which costs milliseconds and memory. A process
/// that talks only to a plain HTTP endpoint on this machine never needs them,
/// and one that will need them can call [`Self::load`] on another thread while
/// it does its other startup work: a handshake that arrives early waits for that
/// load instead of starting a second one.
#[derive(Debug)]
pub struct DeferredVerifier {
    load: LoadVerifier,
    provider: Arc<CryptoProvider>,
    loaded: OnceLock<Result<Arc<dyn ServerCertVerifier>, Error>>,
}

impl DeferredVerifier {
    pub fn new(provider: Arc<CryptoProvider>, load: LoadVerifier) -> Self {
        Self {
            load,
            provider,
            loaded: OnceLock::new(),
        }
    }

    /// The verifier with its roots loaded, loading them if nothing has yet.
    ///
    /// A failed load is kept: every handshake is then refused with its error,
    /// and none is accepted unverified.
    pub fn load(&self) -> Result<&dyn ServerCertVerifier, Error> {
        match self.loaded.get_or_init(|| (self.load)(self.provider.clone())) {
            Ok(verifier) => Ok(verifier.as_ref()),
            Err(error) => Err(error.clone()),
        }
    }
}

impl ServerCertVerifier for DeferredVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        self.load()?
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}
