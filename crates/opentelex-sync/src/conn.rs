//! TCP and TLS. Hands out a byte stream that is safe to sign in on.

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use opentelex_core::Error;
use opentelex_core::models::{Security, ServerSettings};
use rustls_platform_verifier::BuilderVerifierExt;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use tokio_rustls::rustls::crypto::{self, CryptoProvider};
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{self, ClientConfig, DigitallySignedStruct, SignatureScheme};

const PER_ADDRESS: Duration = Duration::from_secs(8);
const HANDSHAKE: Duration = Duration::from_secs(20);

pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send + Sync {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + Sync> Stream for T {}
pub type Io = Box<dyn Stream>;

fn bare_host(host: &str) -> &str {
    host.trim().trim_start_matches('[').trim_end_matches(']')
}

pub fn is_loopback(host: &str) -> bool {
    let host = bare_host(host);
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

pub async fn tcp(server: &ServerSettings) -> Result<TcpStream, Error> {
    let host = bare_host(&server.imap.host);
    let local = is_loopback(host);
    if server.imap.security == Security::None && !local {
        return Err(Error::Invalid(format!(
            "{host} must be reached over an encrypted connection"
        )));
    }
    let found = timeout(
        PER_ADDRESS,
        tokio::net::lookup_host((host, server.imap.port)),
    )
    .await
    .map_err(|_| Error::Network(format!("looking up {host} took too long")))?
    .map_err(|_| Error::Network(format!("{host} was not found")))?;
    // "localhost" is only trusted as far as it really is this machine.
    let mut addresses: Vec<SocketAddr> = found.filter(|a| !local || a.ip().is_loopback()).collect();
    // Broken IPv6 is common; alternate families so it costs one try at most.
    let first_v6 = addresses.first().is_some_and(SocketAddr::is_ipv6);
    let (a, b): (Vec<_>, Vec<_>) = addresses.iter().partition(|x| x.is_ipv6() == first_v6);
    addresses = Vec::new();
    for i in 0..a.len().max(b.len()) {
        addresses.extend(a.get(i));
        addresses.extend(b.get(i));
    }
    let mut last = Error::Network(format!("{host} has no usable address"));
    for address in addresses.into_iter().take(6) {
        match timeout(PER_ADDRESS, TcpStream::connect(address)).await {
            Ok(Ok(stream)) => {
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
                last = Error::Network(format!("{host} refused the connection"));
            }
            Ok(Err(e)) => last = Error::Network(format!("{host}: {e}")),
            Err(_) => last = Error::Network(format!("{host} did not answer")),
        }
    }
    Err(last)
}

pub async fn tls(stream: TcpStream, server: &ServerSettings) -> Result<Io, Error> {
    let host = bare_host(&server.imap.host);
    let config = if server.provider == "proton" && is_loopback(host) {
        bridge_config()
    } else {
        verified_config()?
    };
    let name = ServerName::try_from(host.to_owned())
        .map_err(|_| Error::Invalid(format!("{host} is not a valid server name")))?;
    match timeout(HANDSHAKE, TlsConnector::from(config).connect(name, stream)).await {
        Ok(Ok(stream)) => Ok(Box::new(stream)),
        Ok(Err(e)) => {
            let tls = e.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>());
            Err(match tls {
                Some(rustls::Error::InvalidCertificate(_)) => {
                    Error::Server(format!("the certificate of {host} could not be verified"))
                }
                _ => Error::Network(format!("no secure connection to {host}: {e}")),
            })
        }
        Err(_) => Err(Error::Network(format!(
            "{host} did not complete a secure connection"
        ))),
    }
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(crypto::aws_lc_rs::default_provider())
}

fn verified_config() -> Result<Arc<ClientConfig>, Error> {
    static CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    if let Some(config) = CONFIG.get() {
        return Ok(config.clone());
    }
    let config = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .and_then(|b| b.with_platform_verifier())
        .map_err(|e| Error::Network(format!("TLS is not available: {e}")))?
        .with_no_client_auth();
    Ok(CONFIG.get_or_init(|| Arc::new(config)).clone())
}

/// Proton Bridge runs on this machine with a certificate it made itself.
fn bridge_config() -> Arc<ClientConfig> {
    let provider = provider();
    let verifier = Arc::new(AnyCertificate(provider.clone()));
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("the default provider supports the default versions")
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    Arc::new(config)
}

#[derive(Debug)]
struct AnyCertificate(Arc<CryptoProvider>);

impl ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_names() {
        for host in [
            "localhost",
            "LOCALHOST",
            "127.0.0.1",
            "127.9.9.9",
            "::1",
            "[::1]",
        ] {
            assert!(is_loopback(host), "{host}");
        }
        for host in [
            "localhost.example.com",
            "127.0.0.1.example.com",
            "10.0.0.1",
            "example.com",
            "0.0.0.0",
        ] {
            assert!(!is_loopback(host), "{host}");
        }
    }
}
