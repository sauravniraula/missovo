use std::future::Future;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use opentelex_core::models::{Endpoint, Security, ServerSettings};
use opentelex_core::{Credential, Error};
use rustls_platform_verifier::BuilderVerifierExt;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpStream, lookup_host};
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use tokio_rustls::rustls::crypto::{CryptoProvider, aws_lc_rs};
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{self, ClientConfig, DigitallySignedStruct, SignatureScheme};

use crate::SendError;

type Result<T> = std::result::Result<T, SendError>;

/// Longest reply we are willing to buffer.
const MAX_REPLY: u64 = 64 * 1024;
const CHUNK: usize = 16 * 1024;

pub(crate) struct Options {
    /// Per address, and again for the TLS handshake.
    pub connect: Duration,
    /// One command and its reply, or one chunk of the message.
    pub command: Duration,
    /// Waiting for the verdict after the final dot. Giving up early leaves the
    /// outcome unknown, so this is the ten minutes RFC 5321 asks for.
    pub accept: Duration,
    /// Replaces the system trust store in tests.
    pub tls: Option<Arc<ClientConfig>>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(15),
            command: Duration::from_secs(60),
            accept: Duration::from_secs(600),
            tls: None,
        }
    }
}

trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

struct Reply {
    code: u16,
    lines: Vec<String>,
}

impl Reply {
    fn text(&self) -> String {
        let text: String = self
            .lines
            .join(" ")
            .chars()
            .filter(|c| !c.is_control())
            .take(300)
            .collect();
        format!("{} {}", self.code, text.trim())
    }

    /// Accepts a reply of the expected class (2 for 2xx, 3 for 3xx).
    fn expect(self, class: u16) -> Result<Reply> {
        match self.code / 100 {
            c if c == class => Ok(self),
            5 => Err(SendError::Final(Error::Server(self.text()))),
            _ => Err(SendError::Retry(Error::Server(self.text()))),
        }
    }
}

pub(crate) struct Client<'a> {
    io: BufReader<Box<dyn Stream>>,
    options: &'a Options,
    /// EHLO keywords with their parameters, in upper case.
    extensions: Vec<String>,
}

impl<'a> Client<'a> {
    /// Connects, secures the connection and introduces itself.
    pub async fn connect(server: &ServerSettings, options: &'a Options) -> Result<Self> {
        let Endpoint {
            host,
            port,
            security,
        } = &server.smtp;
        let loopback = is_loopback(host);
        if *security == Security::None && !loopback {
            return Err(invalid(format!(
                "Refusing to connect to {host} without encryption"
            )));
        }
        // Proton Bridge runs on this machine with a certificate it signs itself.
        let any_certificate = loopback && server.provider == "proton";

        let tcp = open(host, *port, options.connect).await?;
        let stream: Box<dyn Stream> = if *security == Security::Tls {
            handshake(tcp, host, any_certificate, options).await?
        } else {
            Box::new(tcp)
        };
        let mut client = Client {
            io: BufReader::new(stream),
            options,
            extensions: Vec::new(),
        };
        client.reply(options.command).await?.expect(2)?;
        client.hello().await?;

        if *security == Security::StartTls {
            if !client.offers("STARTTLS") {
                return Err(SendError::Final(Error::Server(format!(
                    "{host} does not offer STARTTLS, so the connection would not be encrypted"
                ))));
            }
            client.command("STARTTLS").await?.expect(2)?;
            // Anything already buffered was sent in the clear by someone hoping
            // it would be taken for part of the encrypted session.
            if !client.io.buffer().is_empty() {
                return Err(SendError::Final(Error::Server(format!(
                    "{host} sent unexpected data before encryption started"
                ))));
            }
            let plain = client.io.into_inner();
            client.io = BufReader::new(handshake(plain, host, any_certificate, options).await?);
            client.hello().await?;
        }
        Ok(client)
    }

    pub async fn sign_in(&mut self, username: &str, credential: &Credential) -> Result<()> {
        let encode = |s: &str| BASE64_STANDARD.encode(s);
        let (Credential::Password(secret) | Credential::Bearer(secret)) = credential;
        if username.contains('\0') || secret.contains(['\0', '\x01']) {
            return Err(auth("the user name or password has invalid characters"));
        }

        let steps = match credential {
            Credential::Bearer(token) => {
                if !self.offers_auth("XOAUTH2") {
                    return Err(auth("this server does not accept account sign-in (OAuth)"));
                }
                let response = format!("user={username}\x01auth=Bearer {token}\x01\x01");
                vec![format!("AUTH XOAUTH2 {}", encode(&response))]
            }
            Credential::Password(password) => {
                if self.offers_auth("PLAIN") {
                    let response = format!("\0{username}\0{password}");
                    vec![format!("AUTH PLAIN {}", encode(&response))]
                } else if self.offers_auth("LOGIN") {
                    vec!["AUTH LOGIN".into(), encode(username), encode(password)]
                } else {
                    return Err(auth("this server does not accept passwords"));
                }
            }
        };

        let last = steps.len() - 1;
        for (i, step) in steps.iter().enumerate() {
            let mut reply = self.command(step).await?;
            if i == last && reply.code == 334 {
                // XOAUTH2 explains a refusal in a challenge; an empty answer
                // gets the real status.
                reply = self.command("").await?;
            }
            // A server may quote the command back at us.
            for sent in [secret.as_str(), step.rsplit(' ').next().unwrap_or(step)] {
                if !sent.is_empty() {
                    for line in &mut reply.lines {
                        *line = line.replace(sent, "[hidden]");
                    }
                }
            }
            if reply.code / 100 == 5 {
                return Err(auth(&reply.text()));
            }
            reply.expect(if i == last { 2 } else { 3 })?;
        }
        Ok(())
    }

    pub async fn deliver(&mut self, sender: &str, recipients: &[String], raw: &[u8]) -> Result<()> {
        let mut mail = format!("MAIL FROM:<{sender}>");
        if let Some(limit) = self.extension("SIZE") {
            let limit: usize = limit.parse().unwrap_or(0);
            if limit > 0 && raw.len() > limit {
                return Err(invalid(format!(
                    "This message is {} MB, but the mail server accepts at most {} MB",
                    raw.len().div_ceil(1_000_000),
                    limit / 1_000_000
                )));
            }
            mail += &format!(" SIZE={}", raw.len());
        }
        if !raw.is_ascii() && self.offers("8BITMIME") {
            mail += " BODY=8BITMIME";
        }
        if !sender.is_ascii() || !recipients.iter().all(|r| r.is_ascii()) {
            if !self.offers("SMTPUTF8") {
                return Err(invalid(
                    "This mail server cannot send to addresses with international characters"
                        .into(),
                ));
            }
            mail += " SMTPUTF8";
        }
        self.command(&mail).await?.expect(2)?;

        let mut refused = Vec::new();
        let mut permanent = false;
        for recipient in recipients {
            let reply = self.command(&format!("RCPT TO:<{recipient}>")).await?;
            if reply.code == 421 {
                // The server is hanging up, which says nothing about the address.
                return Err(SendError::Retry(Error::Server(reply.text())));
            }
            if reply.code / 100 != 2 {
                permanent |= reply.code / 100 == 5;
                refused.push(format!("{recipient} ({})", reply.text()));
            }
        }
        if !refused.is_empty() {
            let error = Error::Server(format!(
                "nothing was sent because these recipients were refused: {}",
                refused.join(", ")
            ));
            return Err(if permanent {
                SendError::Final(error)
            } else {
                SendError::Retry(error)
            });
        }

        self.command("DATA").await?.expect(3)?;
        if let Err(e) = self.write_body(raw).await {
            // The server may have said why before it hung up.
            return Err(match self.reply(Duration::from_secs(2)).await {
                Ok(reply) if reply.code / 100 == 5 => SendError::Final(Error::Server(reply.text())),
                _ => e,
            });
        }

        // From the first byte of the final dot on, the server may deliver.
        let unknown = |e: SendError| {
            let (SendError::Retry(e) | SendError::Final(e)) = e;
            SendError::Final(Error::Server(format!(
                "the connection failed before the server confirmed the message, so it may or may not have been sent ({e})"
            )))
        };
        self.write(b".\r\n").await.map_err(unknown)?;
        let reply = self.reply(self.options.accept).await.map_err(unknown)?;
        match reply.code / 100 {
            2 => Ok(()),
            // Still a refusal: the server has not taken responsibility for it.
            4 => Err(SendError::Retry(Error::Server(reply.text()))),
            _ => Err(SendError::Final(Error::Server(reply.text()))),
        }
    }

    /// Best effort; the outcome is already known.
    pub async fn quit(mut self) {
        let _ = timeout(Duration::from_secs(2), self.command("QUIT")).await;
    }

    async fn hello(&mut self) -> Result<()> {
        // An address literal keeps the name of the user's computer private.
        let reply = self.command("EHLO [127.0.0.1]").await?.expect(2)?;
        self.extensions = reply
            .lines
            .iter()
            .skip(1)
            .map(|l| l.trim().to_ascii_uppercase())
            .collect();
        Ok(())
    }

    /// The parameters of an EHLO keyword, if the server announced it.
    fn extension(&self, name: &str) -> Option<&str> {
        self.extensions.iter().find_map(|line| {
            let (keyword, rest) = line.split_once(' ').unwrap_or((line, ""));
            (keyword == name).then_some(rest)
        })
    }

    fn offers(&self, name: &str) -> bool {
        self.extension(name).is_some()
    }

    fn offers_auth(&self, mechanism: &str) -> bool {
        self.extension("AUTH")
            .is_some_and(|list| list.split_whitespace().any(|m| m == mechanism))
    }

    async fn command(&mut self, line: &str) -> Result<Reply> {
        self.write(format!("{line}\r\n").as_bytes()).await?;
        self.reply(self.options.command).await
    }

    async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        let io = &mut self.io;
        within(self.options.command, async {
            io.write_all(bytes).await?;
            io.flush().await
        })
        .await
    }

    /// Writes everything up to, but not including, the final dot.
    async fn write_body(&mut self, raw: &[u8]) -> Result<()> {
        let mut out = Vec::with_capacity(CHUNK + CHUNK / 8);
        let mut line_start = true;
        for chunk in raw.chunks(CHUNK) {
            out.clear();
            for &byte in chunk {
                // Lone CR and LF count as line ends too: some servers read them
                // that way, and could be talked into ending the message early.
                if line_start && byte == b'.' {
                    out.push(b'.');
                }
                out.push(byte);
                line_start = matches!(byte, b'\r' | b'\n');
            }
            self.write(&out).await?;
        }
        if !raw.ends_with(b"\r\n") {
            self.write(b"\r\n").await?;
        }
        Ok(())
    }

    async fn reply(&mut self, limit: Duration) -> Result<Reply> {
        let mut io = (&mut self.io).take(MAX_REPLY);
        within(limit, async {
            let mut reply = Reply {
                code: 0,
                lines: Vec::new(),
            };
            loop {
                let mut line = Vec::new();
                io.read_until(b'\n', &mut line).await?;
                if line.last() != Some(&b'\n') {
                    return Err(std::io::Error::other("the connection was closed"));
                }
                let line = String::from_utf8_lossy(&line);
                let line = line.trim_end();
                let code = line.get(..3).and_then(|c| c.parse().ok());
                let (Some(code @ 200..=599), separator) = (code, line.as_bytes().get(3)) else {
                    return Err(std::io::Error::other("the reply was not valid SMTP"));
                };
                reply.code = code;
                reply.lines.push(line.get(4..).unwrap_or("").to_owned());
                if separator != Some(&b'-') {
                    return Ok(reply);
                }
            }
        })
        .await
    }
}

/// Fails before anything is sent if an address could not be written safely.
pub(crate) fn check_envelope(sender: &str, recipients: &[String]) -> Result<()> {
    if recipients.is_empty() {
        return Err(invalid("The message has no recipients".into()));
    }
    for address in recipients.iter().map(String::as_str).chain([sender]) {
        let bad = |c: char| c.is_control() || c.is_whitespace() || c == '<' || c == '>';
        if !address.contains('@') || address.contains(bad) {
            return Err(invalid(format!("{address:?} is not a valid email address")));
        }
    }
    Ok(())
}

fn invalid(message: String) -> SendError {
    SendError::Final(Error::Invalid(message))
}

fn auth(message: &str) -> SendError {
    SendError::Final(Error::Auth(message.to_owned()))
}

fn network(message: impl ToString) -> SendError {
    SendError::Retry(Error::Network(message.to_string()))
}

/// Says which server could not be reached.
fn naming(host: &str, error: SendError) -> SendError {
    match error {
        SendError::Retry(Error::Network(e)) => network(format!("{host}: {e}")),
        other => other,
    }
}

async fn within<T>(limit: Duration, work: impl Future<Output = std::io::Result<T>>) -> Result<T> {
    match timeout(limit, work).await {
        Ok(result) => result.map_err(network),
        Err(_) => Err(network("the server took too long to answer")),
    }
}

fn is_loopback(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

async fn open(host: &str, port: u16, limit: Duration) -> Result<TcpStream> {
    let addresses = within(limit, lookup_host((host, port)))
        .await
        .map_err(|e| naming(host, e))?;
    let mut error = network(format!("{host} has no address"));
    // One at a time, so a broken IPv6 route cannot use up the IPv4 attempt.
    for address in addresses {
        match within(limit, TcpStream::connect(address)).await {
            Ok(tcp) => {
                let _ = tcp.set_nodelay(true);
                return Ok(tcp);
            }
            Err(e) => error = naming(host, e),
        }
    }
    Err(error)
}

async fn handshake(
    stream: impl Stream + 'static,
    host: &str,
    any_certificate: bool,
    options: &Options,
) -> Result<Box<dyn Stream>> {
    let config = match &options.tls {
        _ if any_certificate => accept_any_certificate(),
        Some(config) => Ok(config.clone()),
        None => system_trust(),
    }
    .map_err(network)?;
    let name = ServerName::try_from(host.to_owned())
        .map_err(|_| invalid(format!("{host} is not a valid server name")))?;
    let tls = within(
        options.connect,
        TlsConnector::from(config).connect(name, stream),
    )
    .await
    .map_err(|e| naming(host, e))?;
    Ok(Box::new(tls))
}

fn system_trust() -> std::result::Result<Arc<ClientConfig>, rustls::Error> {
    let provider = Arc::new(aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_platform_verifier()?
        .with_no_client_auth();
    Ok(Arc::new(config))
}

fn accept_any_certificate() -> std::result::Result<Arc<ClientConfig>, rustls::Error> {
    let provider = Arc::new(aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyCertificate(provider)))
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// Only for Proton Bridge on this machine.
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
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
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
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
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
