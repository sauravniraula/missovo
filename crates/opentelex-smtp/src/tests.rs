//! Every case runs against a scripted server on a loopback port.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use opentelex_core::models::{AuthKind, Endpoint, Security, ServerSettings};
use opentelex_core::{Credential, Error};
use rcgen::CertifiedKey;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::crypto::aws_lc_rs;
use tokio_rustls::rustls::pki_types::PrivateKeyDer;
use tokio_rustls::rustls::{ClientConfig, RootCertStore, ServerConfig};

use crate::client::Options;
use crate::{SendError, send_with, verify_with};

const PASSWORD: &str = "hunter2 & café";
const RAW: &[u8] = b"Subject: hi\r\n\r\nhello\r\n";

/// Instead of a reply: drop the connection, or say nothing at all.
const CLOSE: &str = "close";
const HANG: &str = "hang";

#[derive(Default)]
struct Log {
    connections: usize,
    commands: Vec<String>,
    /// What arrived between DATA and the final dot, still dot-stuffed.
    data: Vec<u8>,
    /// Commands seen before the connection was encrypted.
    in_clear: usize,
}

#[derive(Clone)]
struct Script {
    security: Security,
    extensions: Vec<&'static str>,
    /// First matching prefix wins; "" is the greeting and "." the final dot.
    replies: Vec<(&'static str, String)>,
    /// Drop the connection after this many bytes of message.
    cut_data_at: Option<usize>,
}

impl Script {
    fn new() -> Self {
        Script {
            security: Security::None,
            extensions: vec!["8BITMIME", "SIZE 1000000", "AUTH PLAIN LOGIN XOAUTH2"],
            replies: Vec::new(),
            cut_data_at: None,
        }
    }

    fn security(mut self, security: Security) -> Self {
        self.security = security;
        self
    }

    fn extensions(mut self, extensions: &[&'static str]) -> Self {
        self.extensions = extensions.to_vec();
        self
    }

    fn on(mut self, command: &'static str, reply: impl Into<String>) -> Self {
        self.replies.push((command, reply.into()));
        self
    }

    fn reply(&self, command: &str) -> String {
        let scripted = self
            .replies
            .iter()
            .find(|(prefix, _)| match *prefix {
                "" | "." => command == *prefix,
                p => command.starts_with(p),
            })
            .map(|(_, reply)| reply.clone());
        scripted.unwrap_or_else(|| match command.split(' ').next().unwrap() {
            "" => "220 test ESMTP".into(),
            "EHLO" => {
                let mut lines = vec!["test"];
                lines.extend(&self.extensions);
                let last = lines.pop().unwrap();
                let mut reply: String = lines.iter().map(|l| format!("250-{l}\r\n")).collect();
                reply += &format!("250 {last}");
                reply
            }
            "AUTH" => "235 welcome".into(),
            "DATA" => "354 go on".into(),
            "QUIT" => "221 bye".into(),
            _ => "250 ok".into(),
        })
    }

    async fn start(self) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let CertifiedKey { cert, signing_key } =
            rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(cert.der().clone()).unwrap();
        let provider = Arc::new(aws_lc_rs::default_provider());
        let client = ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let server = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![cert.der().clone()],
                PrivateKeyDer::Pkcs8(signing_key.serialize_der().into()),
            )
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(server));

        let log = Arc::new(Mutex::new(Log::default()));
        let (script, shared) = (self.clone(), log.clone());
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                shared.lock().unwrap().connections += 1;
                let (script, log, acceptor) = (script.clone(), shared.clone(), acceptor.clone());
                tokio::spawn(async move {
                    if script.security == Security::Tls {
                        if let Ok(tls) = acceptor.accept(tcp).await {
                            script.talk(tls, &log, true, true).await;
                        }
                    } else if let Some(tcp) = script.talk(tcp, &log, true, false).await
                        && let Ok(tls) = acceptor.accept(tcp).await
                    {
                        script.talk(tls, &log, false, true).await;
                    }
                });
            }
        });
        Server {
            settings: ServerSettings {
                provider: "imap".into(),
                username: "ann@example.com".into(),
                imap: Endpoint {
                    host: "localhost".into(),
                    port: 1,
                    security: self.security,
                },
                smtp: Endpoint {
                    host: "localhost".into(),
                    port,
                    security: self.security,
                },
                auth: vec![AuthKind::Password],
                hint: None,
                help_url: None,
            },
            options: Options {
                connect: Duration::from_secs(5),
                command: Duration::from_millis(500),
                accept: Duration::from_millis(500),
                tls: Some(Arc::new(client)),
            },
            log,
        }
    }

    /// Returns the stream when the client asked for STARTTLS.
    async fn talk<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        stream: S,
        log: &Mutex<Log>,
        greet: bool,
        encrypted: bool,
    ) -> Option<S> {
        let mut io = BufReader::new(stream);
        if greet && !self.answer(&mut io, "").await {
            return None;
        }
        loop {
            let mut line = Vec::new();
            io.read_until(b'\n', &mut line).await.ok()?;
            let line = String::from_utf8(line).unwrap();
            let line = line.strip_suffix("\r\n")?;
            {
                let mut log = log.lock().unwrap();
                log.commands.push(line.to_owned());
                log.in_clear += usize::from(!encrypted);
            }
            if !self.answer(&mut io, line).await {
                return None;
            }
            if line == "STARTTLS" {
                return Some(io.into_inner());
            }
            if line == "DATA" && self.reply(line).starts_with('3') {
                loop {
                    let mut line = Vec::new();
                    io.read_until(b'\n', &mut line).await.ok()?;
                    if line.is_empty() {
                        return None;
                    }
                    if line == b".\r\n" {
                        break;
                    }
                    let mut log = log.lock().unwrap();
                    log.data.extend(line);
                    if self.cut_data_at.is_some_and(|n| log.data.len() >= n) {
                        return None;
                    }
                }
                if !self.answer(&mut io, ".").await {
                    return None;
                }
            }
        }
    }

    async fn answer(&self, io: &mut (impl AsyncWrite + Unpin), command: &str) -> bool {
        match self.reply(command).as_str() {
            CLOSE => return false,
            HANG => std::future::pending().await,
            reply => {
                let _ = io.write_all(format!("{reply}\r\n").as_bytes()).await;
                let _ = io.flush().await;
            }
        }
        true
    }
}

struct Server {
    settings: ServerSettings,
    options: Options,
    log: Arc<Mutex<Log>>,
}

impl Server {
    fn log(&self) -> MutexGuard<'_, Log> {
        self.log.lock().unwrap()
    }

    fn saw(&self, prefix: &str) -> bool {
        self.log().commands.iter().any(|c| c.starts_with(prefix))
    }

    async fn verify(&self, credential: Credential) -> opentelex_core::Result<()> {
        verify_with(&self.settings, &credential, &self.options).await
    }

    async fn send_to(&self, recipients: &[&str], raw: &[u8]) -> Result<(), SendError> {
        let recipients: Vec<String> = recipients.iter().map(|r| r.to_string()).collect();
        send_with(
            &self.settings,
            &password(),
            "ann@example.com",
            &recipients,
            raw,
            &self.options,
        )
        .await
    }

    async fn send(&self) -> Result<(), SendError> {
        self.send_to(&["bob@example.com"], RAW).await
    }
}

fn password() -> Credential {
    Credential::Password(PASSWORD.into())
}

fn bearer() -> Credential {
    Credential::Bearer("ya29.token".into())
}

fn decode(command: &str) -> String {
    let encoded = command.rsplit(' ').next().unwrap();
    String::from_utf8(BASE64_STANDARD.decode(encoded).unwrap()).unwrap()
}

#[track_caller]
fn retry(result: Result<(), SendError>) -> Error {
    match result {
        Err(SendError::Retry(e)) => e,
        other => panic!("expected Retry, got {other:?}"),
    }
}

#[track_caller]
fn fatal(result: Result<(), SendError>) -> Error {
    match result {
        Err(SendError::Final(e)) => e,
        other => panic!("expected Final, got {other:?}"),
    }
}

#[tokio::test]
async fn sends_over_every_kind_of_connection() {
    for security in [Security::None, Security::Tls, Security::StartTls] {
        let server = Script::new()
            .security(security)
            .extensions(&["STARTTLS", "AUTH PLAIN"])
            .start()
            .await;
        server
            .send_to(&["bob@example.com", "eve@example.com"], RAW)
            .await
            .unwrap();
        let log = server.log();
        let tail: Vec<_> = log.commands.iter().rev().take(5).rev().collect();
        assert_eq!(
            tail,
            [
                "MAIL FROM:<ann@example.com>",
                "RCPT TO:<bob@example.com>",
                "RCPT TO:<eve@example.com>",
                "DATA",
                "QUIT"
            ]
        );
        assert_eq!(log.data, RAW);
        match security {
            Security::Tls => assert_eq!(log.in_clear, 0),
            // EHLO and STARTTLS, nothing more.
            Security::StartTls => assert_eq!(log.in_clear, 2),
            Security::None => {}
        }
    }
}

#[tokio::test]
async fn stripped_starttls_is_refused_before_signing_in() {
    let server = Script::new()
        .security(Security::StartTls)
        .extensions(&["AUTH PLAIN LOGIN"])
        .start()
        .await;
    let error = fatal(server.send().await).to_string();
    assert!(error.contains("STARTTLS"), "{error}");
    server.verify(password()).await.unwrap_err();
    assert!(!server.saw("AUTH") && !server.saw("MAIL"));
}

#[tokio::test]
async fn refused_starttls_never_falls_back_to_plain() {
    let server = Script::new()
        .security(Security::StartTls)
        .extensions(&["STARTTLS", "AUTH PLAIN"])
        .on("STARTTLS", "454 TLS not available")
        .start()
        .await;
    retry(server.send().await);
    assert!(!server.saw("AUTH") && !server.saw("MAIL"));
}

#[tokio::test]
async fn data_injected_before_the_handshake_is_refused() {
    let server = Script::new()
        .security(Security::StartTls)
        .extensions(&["STARTTLS", "AUTH PLAIN"])
        .on("STARTTLS", "220 go\r\n250 AUTH PLAIN")
        .start()
        .await;
    fatal(server.send().await);
    assert!(!server.saw("AUTH"));
}

#[tokio::test]
async fn untrusted_certificates_are_refused() {
    for security in [Security::Tls, Security::StartTls] {
        let mut server = Script::new()
            .security(security)
            .extensions(&["STARTTLS", "AUTH PLAIN"])
            .start()
            .await;
        // Real trust store: the self-signed certificate is unknown to it.
        server.options.tls = None;
        let error = retry(server.send().await).to_string();
        assert!(
            error.contains("localhost: invalid peer certificate"),
            "{error}"
        );
        assert!(!server.saw("AUTH"));
    }
}

#[tokio::test]
async fn certificates_for_another_host_are_refused() {
    let mut server = Script::new().security(Security::Tls).start().await;
    // The certificate is trusted, but only for "localhost".
    server.settings.smtp.host = "127.0.0.1".into();
    retry(server.send().await);
    assert!(server.log().commands.is_empty());
}

#[tokio::test]
async fn proton_bridge_may_sign_its_own_certificate() {
    for security in [Security::Tls, Security::StartTls] {
        let mut server = Script::new()
            .security(security)
            .extensions(&["STARTTLS", "AUTH PLAIN"])
            .start()
            .await;
        server.options.tls = None;
        server.settings.provider = "proton".into();
        server.settings.smtp.host = "127.0.0.1".into();
        server.send().await.unwrap();
    }
}

#[tokio::test]
async fn plain_connections_are_for_loopback_only() {
    let mut server = Script::new().start().await;
    server.settings.smtp.host = "smtp.example.com".into();
    assert!(matches!(fatal(server.send().await), Error::Invalid(_)));
    assert!(matches!(
        server.verify(password()).await,
        Err(Error::Invalid(_))
    ));
}

#[tokio::test]
async fn signs_in_with_plain_login_and_xoauth2() {
    let server = Script::new().start().await;
    server.verify(password()).await.unwrap();
    server.verify(bearer()).await.unwrap();
    {
        let log = server.log();
        let auth: Vec<_> = log
            .commands
            .iter()
            .filter(|c| c.starts_with("AUTH"))
            .collect();
        assert_eq!(decode(auth[0]), format!("\0ann@example.com\0{PASSWORD}"));
        assert!(auth[1].starts_with("AUTH XOAUTH2 "));
        assert_eq!(
            decode(auth[1]),
            "user=ann@example.com\x01auth=Bearer ya29.token\x01\x01"
        );
    }

    let user = BASE64_STANDARD.encode("ann@example.com");
    let server = Script::new()
        .extensions(&["AUTH LOGIN"])
        .on("AUTH LOGIN", "334 VXNlcm5hbWU6")
        .on(user.leak(), "334 UGFzc3dvcmQ6")
        .on(BASE64_STANDARD.encode(PASSWORD).leak(), "235 ok")
        .start()
        .await;
    server.verify(password()).await.unwrap();
    assert!(!server.saw("MAIL"));
    assert_eq!(server.log().commands.last().unwrap(), "QUIT");
}

#[tokio::test]
async fn rejected_sign_in_is_an_auth_error_without_the_password() {
    let echoed = BASE64_STANDARD.encode(format!("\0ann@example.com\0{PASSWORD}"));
    let server = Script::new()
        .on("AUTH", format!("535 5.7.8 bad: {echoed} {PASSWORD}"))
        .start()
        .await;
    for error in [
        server.verify(password()).await.unwrap_err(),
        fatal(server.send().await),
    ] {
        assert!(matches!(error, Error::Auth(_)), "{error:?}");
        let text = format!("{error} {error:?}");
        assert!(text.contains("5.7.8"), "{text}");
        assert!(
            !text.contains(&echoed) && !text.contains(PASSWORD),
            "{text}"
        );
    }
    assert!(!server.saw("MAIL"));
}

#[tokio::test]
async fn rejected_token_answers_the_challenge() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    // `Script` cannot tell the empty answer from its greeting.
    let mut server = Script::new().start().await;
    server.settings.smtp.port = listener.local_addr().unwrap().port();
    let peer = tokio::spawn(async move {
        let mut io = BufReader::new(listener.accept().await.unwrap().0);
        let mut seen = Vec::new();
        for reply in [
            "220 test",
            "250-test\r\n250 AUTH XOAUTH2",
            "334 eyJzdGF0dXMiOiI0MDAifQ==",
            "535 5.7.8 not accepted",
        ] {
            io.write_all(format!("{reply}\r\n").as_bytes())
                .await
                .unwrap();
            let mut line = String::new();
            io.read_line(&mut line).await.unwrap();
            seen.push(line);
        }
        seen
    });
    let error = server.verify(bearer()).await.unwrap_err();
    assert!(matches!(&error, Error::Auth(m) if m.contains("5.7.8")));
    assert_eq!(peer.await.unwrap()[2], "\r\n");
}

#[tokio::test]
async fn a_busy_sign_in_service_is_not_a_wrong_password() {
    let server = Script::new()
        .on("AUTH", "454 4.7.0 try later")
        .start()
        .await;
    assert!(matches!(retry(server.send().await), Error::Server(_)));
}

#[tokio::test]
async fn unsupported_sign_in_methods_are_reported() {
    let server = Script::new().extensions(&["AUTH XOAUTH2"]).start().await;
    assert!(matches!(
        server.verify(password()).await,
        Err(Error::Auth(_))
    ));
    let server = Script::new().extensions(&["AUTH PLAIN"]).start().await;
    assert!(matches!(server.verify(bearer()).await, Err(Error::Auth(_))));
    assert!(!server.saw("AUTH"));
}

#[tokio::test]
async fn failures_before_acceptance_can_be_retried() {
    let mut server = Script::new().start().await;
    let unused = TcpListener::bind("127.0.0.1:0").await.unwrap();
    server.settings.smtp.port = unused.local_addr().unwrap().port();
    drop(unused);
    assert!(matches!(retry(server.send().await), Error::Network(_)));

    for (command, reply) in [
        ("", "421 busy"),
        ("", CLOSE),
        ("", HANG),
        ("EHLO", "421 busy"),
        ("MAIL", "451 later"),
        ("MAIL", CLOSE),
        ("MAIL", HANG),
        ("RCPT", "450 greylisted"),
        ("RCPT", "421 closing"),
        ("DATA", "451 later"),
        ("DATA", CLOSE),
        (".", "451 disk full"),
    ] {
        let server = Script::new().on(command, reply).start().await;
        let error = retry(server.send().await);
        assert!(
            reply == CLOSE || reply == HANG || error.to_string().contains(&reply[..3]),
            "{command} {reply}: {error}"
        );
        assert_eq!(server.log().connections, 1);
    }
}

#[tokio::test]
async fn refusals_are_final() {
    for (command, reply) in [
        ("", "554 go away"),
        ("MAIL", "550 not you"),
        ("RCPT", "550 no such user"),
        ("DATA", "554 no"),
        (".", "554 looks like spam"),
    ] {
        let server = Script::new().on(command, reply).start().await;
        let error = fatal(server.send().await).to_string();
        assert!(error.contains(reply), "{command}: {error}");
    }
}

#[tokio::test]
async fn losing_the_connection_after_the_final_dot_is_final() {
    for reply in [CLOSE, HANG, "what?"] {
        let server = Script::new().on(".", reply).start().await;
        let error = fatal(server.send().await).to_string();
        assert!(error.contains("may or may not"), "{error}");
        assert_eq!(server.log().data, RAW);
        assert_eq!(server.log().connections, 1);
    }
}

#[tokio::test]
async fn losing_the_connection_inside_the_message_can_be_retried() {
    let mut script = Script::new().extensions(&["AUTH PLAIN"]);
    script.cut_data_at = Some(50_000);
    let server = script.start().await;
    let raw = b"0123456789012345678901234567890123456789\r\n".repeat(400_000);
    assert!(matches!(
        retry(server.send_to(&["bob@example.com"], &raw).await),
        Error::Network(_)
    ));
}

#[tokio::test]
async fn one_refused_recipient_stops_the_message_for_everyone() {
    let server = Script::new()
        .on("RCPT TO:<nobody@", "550 5.1.1 unknown")
        .on("RCPT TO:<full@", "452 4.2.2 mailbox full")
        .start()
        .await;
    let to = ["bob@example.com", "nobody@example.com", "full@example.com"];
    let error = fatal(server.send_to(&to, RAW).await).to_string();
    assert!(error.contains("nobody@example.com (550"), "{error}");
    assert!(error.contains("full@example.com (452"), "{error}");
    assert!(!error.contains("bob@"), "{error}");
    assert!(!server.saw("DATA"));

    let error = retry(server.send_to(&to[2..], RAW).await).to_string();
    assert!(error.contains("full@example.com"), "{error}");
}

#[tokio::test]
async fn dots_are_stuffed_and_bytes_kept() {
    let cases: [(&[u8], &[u8]); 5] = [
        (b".\r\n..a\r\nb.\r\n", b"..\r\n...a\r\nb.\r\n"),
        (b"a\r\n.\r\nQUIT\r\n", b"a\r\n..\r\nQUIT\r\n"),
        // Servers that accept lone LF or CR as line ends must not see a dot.
        (b"a\n.\nb\r.\r\n", b"a\n..\nb\r..\r\n"),
        (b"no newline", b"no newline\r\n"),
        (b"caf\xe9 \xc3\xa9\r\n", b"caf\xe9 \xc3\xa9\r\n"),
    ];
    for (raw, wire) in cases {
        let server = Script::new().start().await;
        server.send_to(&["bob@example.com"], raw).await.unwrap();
        assert_eq!(server.log().data, wire);
        assert!(server.saw("MAIL FROM:<ann@example.com> SIZE="));
        assert_eq!(
            server
                .log()
                .commands
                .iter()
                .any(|c| c.contains("BODY=8BITMIME")),
            !raw.is_ascii()
        );
    }

    // A dot at the start of a line that also starts a chunk.
    let raw = [vec![b'x'; 16 * 1024 - 2], b"\r\n.end\r\n".to_vec()].concat();
    let server = Script::new().start().await;
    server.send_to(&["bob@example.com"], &raw).await.unwrap();
    assert!(server.log().data.ends_with(b"x\r\n..end\r\n"));
}

#[tokio::test]
async fn oversized_messages_are_not_uploaded() {
    let server = Script::new().start().await;
    let error = fatal(
        server
            .send_to(&["bob@example.com"], &[b'x'; 1_500_000])
            .await,
    );
    assert!(error.to_string().contains("at most 1 MB"), "{error}");
    assert!(!server.saw("MAIL"));
}

#[tokio::test]
async fn unsafe_or_unsupported_addresses_are_refused() {
    let server = Script::new().start().await;
    for address in ["a@b>\r\nRCPT TO:<c@d", "a b@c", "nobody", ""] {
        assert!(matches!(
            fatal(server.send_to(&[address], RAW).await),
            Error::Invalid(_)
        ));
    }
    fatal(server.send_to(&[], RAW).await);
    assert_eq!(server.log().connections, 0);

    fatal(server.send_to(&["jürgen@example.com"], RAW).await);
    assert!(!server.saw("MAIL"));
    let server = Script::new()
        .extensions(&["AUTH PLAIN", "SMTPUTF8"])
        .start()
        .await;
    server.send_to(&["jürgen@example.com"], RAW).await.unwrap();
    assert!(server.saw("MAIL FROM:<ann@example.com> SMTPUTF8"));
}
