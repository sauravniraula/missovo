//! opentelex-smtp against Postfix. Run with `scripts/e2e.sh`.

use std::sync::LazyLock;

use opentelex_core::models::Security;
use opentelex_core::{Credential, Error};
use opentelex_e2e::{PASSWORD, Server};
use opentelex_smtp::{SendError, send, verify};

static SERVER: LazyLock<Server> = LazyLock::new(|| Server::start("smtp", 53_000));

const SENDER: &str = "ann@opentelex.test";

fn password() -> Credential {
    Credential::Password(PASSWORD.into())
}

fn to(recipients: &[&str]) -> Vec<String> {
    recipients.iter().map(|r| r.to_string()).collect()
}

#[tokio::test]
#[ignore = "needs Docker"]
async fn delivers_over_plain_starttls_and_tls() {
    let cases = [
        ("plain@opentelex.test", SERVER.settings(SENDER)),
        (
            "starttls@opentelex.test",
            SERVER.encrypted_settings(SENDER, Security::StartTls),
        ),
        (
            "tls@opentelex.test",
            SERVER.encrypted_settings(SENDER, Security::Tls),
        ),
    ];
    // Everything that could be mangled on the way: leading dots, 8-bit text,
    // long bodies.
    let mut raw = b"Subject: dots\r\n\r\n.\r\n..two\r\n.\r\nMAIL FROM:<x>\r\n".to_vec();
    raw.extend("caf\u{e9} \u{4f1a}\u{8b70}\r\n".repeat(20_000).as_bytes());

    for (recipient, settings) in cases {
        verify(&settings, &password()).await.unwrap();
        send(&settings, &password(), SENDER, &to(&[recipient]), &raw)
            .await
            .unwrap();
        let mut mailbox = SERVER.mailbox(recipient);
        let mut uids = Vec::new();
        for _ in 0..50 {
            uids = mailbox.uids("INBOX").unwrap();
            if !uids.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert_eq!(uids.len(), 1, "{recipient}");
        // The server puts its own headers in front.
        let arrived = mailbox.raw("INBOX", uids[0]).unwrap();
        assert!(arrived.ends_with(&raw), "{recipient}");
    }
}

#[tokio::test]
#[ignore = "needs Docker"]
async fn self_signed_certificates_are_refused() {
    for security in [Security::StartTls, Security::Tls] {
        let mut settings = SERVER.encrypted_settings(SENDER, security);
        settings.provider = "imap".into();
        assert!(matches!(
            verify(&settings, &password()).await,
            Err(Error::Network(_))
        ));
    }
}

#[tokio::test]
#[ignore = "needs Docker"]
async fn wrong_password_is_an_auth_error() {
    let wrong = Credential::Password("swordfish".into());
    let error = verify(&SERVER.settings(SENDER), &wrong).await.unwrap_err();
    assert!(matches!(error, Error::Auth(_)), "{error:?}");
    assert!(!error.to_string().contains("swordfish"));
}

#[tokio::test]
#[ignore = "needs Docker"]
async fn a_refused_recipient_keeps_the_mail_from_the_others() {
    let settings = SERVER.settings(SENDER);
    let raw = b"Subject: all or nobody\r\n\r\nhi\r\n";
    let send_to = async |recipients: &[&str]| {
        send(&settings, &password(), SENDER, &to(recipients), raw).await
    };

    match send_to(&["spared@opentelex.test", "nobody@opentelex.test"]).await {
        Err(SendError::Final(e)) => assert!(e.to_string().contains("nobody@opentelex.test"), "{e}"),
        other => panic!("{other:?}"),
    }
    match send_to(&["spared@opentelex.test", "full@opentelex.test"]).await {
        Err(SendError::Retry(e)) => assert!(e.to_string().contains("full@opentelex.test"), "{e}"),
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        send_to(&["spared@opentelex.test", "someone@gmail.com"]).await,
        Err(SendError::Final(_))
    ));

    // Mail sent afterwards arrives, so anything earlier would have too.
    send_to(&["spared@opentelex.test"]).await.unwrap();
    let mut mailbox = SERVER.mailbox("spared@opentelex.test");
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    assert_eq!(mailbox.uids("INBOX").unwrap().len(), 1);
}
