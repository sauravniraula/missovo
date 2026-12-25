//! Signing in, against scripted servers.

use std::time::Duration;

use opentelex_core::models::Security;
use opentelex_core::{Credential, Error};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

use super::settings;
use crate::client::{Client, Fail};

/// Serves one connection with `script` and hands back what that returns.
async fn serve<T: Send + 'static, F: Future<Output = T> + Send + 'static>(
    script: impl FnOnce(BufReader<TcpStream>) -> F + Send + 'static,
) -> (u16, tokio::task::JoinHandle<T>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task =
        tokio::spawn(
            async move { script(BufReader::new(listener.accept().await.unwrap().0)).await },
        );
    (port, task)
}

async fn line(s: &mut BufReader<TcpStream>) -> String {
    let mut line = String::new();
    s.read_line(&mut line).await.unwrap();
    line.trim_end().to_owned()
}

async fn say(s: &mut BufReader<TcpStream>, text: &str) {
    s.write_all(text.as_bytes()).await.unwrap();
}

async fn connect(port: u16, security: Security) -> Result<Client, Fail> {
    let mut server = settings(port, 1);
    server.imap.security = security;
    Client::connect(
        &server,
        &CancellationToken::new(),
        Duration::from_millis(500),
    )
    .await
}

fn error(f: Fail) -> Error {
    f.into()
}

#[tokio::test]
async fn plain_text_is_for_this_machine_only() {
    let mut server = settings(143, 1);
    server.imap.host = "mail.example.org".into();
    let e = crate::verify(&server, &Credential::Password("x".into()))
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Invalid(_)), "{e}");
}

#[tokio::test]
async fn starttls_is_required_and_cannot_be_stripped() {
    for greeting in [
        "* OK [CAPABILITY IMAP4rev1] hi\r\n",
        "* PREAUTH [CAPABILITY IMAP4rev1 STARTTLS] hi\r\n",
    ] {
        let (port, task) = serve(async move |mut s| {
            say(&mut s, greeting).await;
            line(&mut s).await
        })
        .await;
        let Err(e) = connect(port, Security::StartTls).await else {
            panic!()
        };
        assert!(
            error(e)
                .to_string()
                .contains("does not offer an encrypted connection")
        );
        assert_eq!(task.await.unwrap(), "", "nothing may be sent");
    }
}

#[tokio::test]
async fn text_after_starttls_is_not_trusted() {
    let (port, task) = serve(async move |mut s| {
        say(&mut s, "* OK [CAPABILITY IMAP4rev1 STARTTLS] hi\r\n").await;
        assert_eq!(line(&mut s).await, "P1 STARTTLS");
        // Arrives together with the reply, so before the handshake.
        say(
            &mut s,
            "P1 OK go\r\n* CAPABILITY IMAP4rev1 AUTH=PLAIN\r\nP1 OK fake\r\n",
        )
        .await;
        let mut first = [0; 1];
        s.read_exact(&mut first).await.unwrap();
        // Then the server hangs up, so no handshake can complete.
        first[0]
    })
    .await;
    let Err(e) = connect(port, Security::StartTls).await else {
        panic!("signed in over plain text")
    };
    assert!(error(e).to_string().contains("no secure connection"));
    assert_eq!(task.await.unwrap(), 22, "a TLS handshake record");
}

#[tokio::test]
async fn login_quotes_and_uses_literals() {
    let (port, task) = serve(async move |mut s| {
        say(&mut s, "* OK [CAPABILITY IMAP4rev1] hi\r\n").await;
        let quoted = line(&mut s).await;
        say(&mut s, "P1 OK [CAPABILITY IMAP4rev1] in\r\n").await;
        let literal = line(&mut s).await;
        say(&mut s, "+ go\r\n").await;
        let mut password = vec![0; "pässé".len()];
        s.read_exact(&mut password).await.unwrap();
        line(&mut s).await;
        say(&mut s, "P2 OK [CAPABILITY IMAP4rev1] in\r\n").await;
        (quoted, literal, String::from_utf8(password).unwrap())
    })
    .await;
    let mut client = connect(port, Security::None).await.unwrap();
    client
        .login("me", &Credential::Password(r#"a"b\c d"#.into()))
        .await
        .unwrap();
    client
        .login("me", &Credential::Password("pässé".into()))
        .await
        .unwrap();
    let (quoted, literal, password) = task.await.unwrap();
    assert_eq!(quoted, r#"P1 LOGIN "me" "a\"b\\c d""#);
    assert_eq!(
        (literal.as_str(), password.as_str()),
        ("P2 LOGIN \"me\" {7}", "pässé")
    );
}

#[tokio::test]
async fn injection_through_credentials_is_refused() {
    let (port, _task) = serve(async move |mut s| {
        say(&mut s, "* OK [CAPABILITY IMAP4rev1] hi\r\n").await;
        line(&mut s).await
    })
    .await;
    let mut client = connect(port, Security::None).await.unwrap();
    let e = client
        .login("me", &Credential::Password("x\r\nP9 DELETE INBOX".into()))
        .await
        .unwrap_err();
    assert!(matches!(e, Fail::Fatal(Error::Auth(_))));
}

#[tokio::test]
async fn refusals_that_are_not_about_the_password() {
    for (reply, auth) in [
        ("P1 NO [UNAVAILABLE] try later\r\n", false),
        ("P1 NO [AUTHENTICATIONFAILED] wrong\r\n", true),
        ("P1 NO wrong\r\n", true),
        ("* BYE too many connections\r\n", false),
    ] {
        let (port, _task) = serve(async move |mut s| {
            say(&mut s, "* OK [CAPABILITY IMAP4rev1] hi\r\n").await;
            line(&mut s).await;
            say(&mut s, reply).await;
            line(&mut s).await
        })
        .await;
        let e = crate::verify(&settings(port, 1), &Credential::Password("x".into()))
            .await
            .unwrap_err();
        assert_eq!(matches!(e, Error::Auth(_)), auth, "{reply}: {e}");
    }
}

#[tokio::test]
async fn servers_that_are_silent_or_not_imap() {
    let (port, _task) = serve(async move |mut s| line(&mut s).await).await;
    let Err(e) = connect(port, Security::None).await else {
        panic!()
    };
    assert!(matches!(error(e), Error::Network(_)));

    let (port, _task) = serve(async move |mut s| {
        say(&mut s, "SSH-2.0-OpenSSH_9.9\r\n").await;
        line(&mut s).await
    })
    .await;
    let Err(e) = connect(port, Security::None).await else {
        panic!()
    };
    assert!(matches!(error(e), Error::Server(_)));
}

#[tokio::test]
async fn an_echoed_command_does_not_reveal_the_password() {
    use base64::Engine as _;
    use base64::prelude::BASE64_STANDARD;
    let secret = r#"hunter2 "x\y] z"#;
    let quoted = r#"hunter2 \"x\\y] z"#;
    let password = Credential::Password(secret.into());
    let token = Credential::Bearer("ya29.secret".into());
    let plain = BASE64_STANDARD.encode(format!("\0me@example.org\0{secret}"));
    let xoauth = BASE64_STANDARD.encode("user=me@example.org\x01auth=Bearer ya29.secret\x01\x01");
    for (caps, credential, blob, bare) in [
        ("IMAP4rev1", &password, "", secret),
        (
            "IMAP4rev1 AUTH=PLAIN SASL-IR LOGINDISABLED",
            &password,
            plain.as_str(),
            secret,
        ),
        (
            "IMAP4rev1 AUTH=XOAUTH2 SASL-IR",
            &token,
            xoauth.as_str(),
            "ya29.secret",
        ),
    ] {
        for prefix in [
            "P1 NO refused: ",
            "P1 BAD [CLIENTBUG] what is ",
            "P1 BAD [",
            "* BYE no ",
        ] {
            let (port, _task) = serve(async move |mut s| {
                say(&mut s, &format!("* OK [CAPABILITY {caps}] hi\r\n")).await;
                let command = line(&mut s).await;
                // As sent, in capitals, and with the quotes taken off.
                let shout = command.to_uppercase();
                say(&mut s, &format!("{prefix}{command} {shout} {bare}\r\n")).await;
                line(&mut s).await
            })
            .await;
            let e = crate::verify(&settings(port, 1), credential)
                .await
                .unwrap_err();
            let text = format!("{e} {e:?}").to_lowercase();
            for leak in [secret, quoted, "hunter2", "y] z", "ya29", blob] {
                assert!(
                    leak.is_empty() || !text.contains(&leak.to_lowercase()),
                    "{leak} in {text}"
                );
            }
        }
    }
}

/// Needs the internet, not an account:
/// `cargo test -p opentelex-sync -- --ignored platform_verifier`
#[tokio::test]
#[ignore]
async fn platform_verifier_accepts_and_refuses() {
    let connect = async |host: &str, port| {
        let mut server = settings(port, 1);
        server.imap.host = host.into();
        server.imap.security = Security::Tls;
        Client::connect(&server, &CancellationToken::new(), Duration::from_secs(20)).await
    };
    for host in [
        "imap.gmail.com",
        "outlook.office365.com",
        "imap.fastmail.com",
    ] {
        let mut client = connect(host, 993).await.map_err(error).unwrap();
        client.capability().await.map_err(error).unwrap();
        assert!(client.has("IMAP4REV1"), "{host}");
        client.logout().await;
    }
    for host in [
        "self-signed.badssl.com",
        "expired.badssl.com",
        "wrong.host.badssl.com",
    ] {
        let mut e = String::new();
        // The site is often too busy to answer.
        for _ in 0..8 {
            let Err(f) = connect(host, 443).await else {
                panic!("{host}")
            };
            let f = error(f);
            e = f.to_string();
            if !matches!(f, Error::Network(_)) {
                break;
            }
        }
        assert!(e.contains("could not be verified"), "{host}: {e}");
    }
}
