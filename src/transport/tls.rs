//! The TLS settings shared by HTTP requests and the exec WebSocket: the cluster's CA bundle
//! (or the platform's trust store), verification on or off, and a client certificate.

use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};

use crate::{Cluster, KubernetesError};

fn tls_error(reason: impl Into<String>) -> KubernetesError {
    KubernetesError::Tls { reason: reason.into() }
}

async fn read(path: &str, what: &str) -> Result<Vec<u8>, KubernetesError> {
    tokio::fs::read(path)
        .await
        .map_err(|_| tls_error(format!("the {what} at {path} cannot be read")))
}

/// The process's crypto provider (Laravel installs ring's), or ring's when none is.
fn provider() -> Arc<CryptoProvider> {
    if let Some(provider) = CryptoProvider::get_default() {
        return Arc::clone(provider);
    }
    // Laravel installs this same provider for the process; it is only reached before it did.
    #[allow(deprecated)]
    Arc::new(rustls::crypto::ring::default_provider())
}

/// A rustls client configuration for `cluster`.
pub(crate) async fn client_config(cluster: &Cluster) -> Result<Arc<ClientConfig>, KubernetesError> {
    let provider = provider();
    let builder = ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .map_err(|error| tls_error(error.to_string()))?;
    let builder = if !cluster.verifies() {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptAnyCertificate(Arc::clone(&provider))))
    } else if let Some(path) = cluster.ca_certificate() {
        let pem = read(path, "CA bundle").await?;
        let mut roots = RootCertStore::empty();
        for certificate in CertificateDer::pem_slice_iter(&pem) {
            let certificate = certificate.map_err(|_| tls_error(format!("the CA bundle at {path} is not PEM")))?;
            roots
                .add(certificate)
                .map_err(|_| tls_error(format!("the CA bundle at {path} holds an unusable certificate")))?;
        }
        if roots.is_empty() {
            return Err(tls_error(format!("the CA bundle at {path} holds no certificate")));
        }
        builder.with_root_certificates(roots)
    } else {
        let verifier = rustls_platform_verifier::Verifier::new(Arc::clone(&provider))
            .map_err(|error| tls_error(format!("the platform trust store is unavailable: {error}")))?;
        builder.dangerous().with_custom_certificate_verifier(Arc::new(verifier))
    };
    let config = match cluster.certificate() {
        Some(certificate_path) => {
            let pem = read(certificate_path, "client certificate").await?;
            let chain: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(&pem)
                .collect::<Result<_, _>>()
                .map_err(|_| tls_error(format!("the client certificate at {certificate_path} is not PEM")))?;
            let key_pem = match cluster.private_key() {
                Some(key_path) => read(key_path, "client key").await?,
                None => pem.clone(),
            };
            let key = PrivateKeyDer::from_pem_slice(&key_pem)
                .map_err(|_| tls_error("the client key is not a PEM private key"))?;
            builder
                .with_client_auth_cert(chain, key)
                .map_err(|_| tls_error("the client certificate and key don't match"))?
        }
        None => builder.with_no_client_auth(),
    };
    Ok(Arc::new(config))
}

/// The server name to verify for `host` (an IPv6 literal loses its brackets).
pub(crate) fn server_name(host: &str) -> Result<ServerName<'static>, KubernetesError> {
    ServerName::try_from(host.trim_matches(['[', ']']).to_owned())
        .map_err(|_| tls_error(format!("{host} is not a valid server name")))
}

/// Trusts any certificate (`without_ssl_verification()`), still checking the handshake's
/// signatures.
#[derive(Debug)]
struct AcceptAnyCertificate(Arc<CryptoProvider>);

impl ServerCertVerifier for AcceptAnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            certificate,
            signature,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            certificate,
            signature,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}
