//! Against a real Dovecot. Docker has to be running, then:
//! `cargo test -p opentelex-sync -- --ignored dovecot`
//! The other side of every check goes through doveadm, not through this crate.

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use opentelex_core::models::*;
use opentelex_core::{Credential, Error, MailAccess};
use tokio_util::sync::CancellationToken;

use super::fake::{FakeSmtp, mail};
use super::{Rig, pause, settings, wait};
use crate::client::Client;
use crate::session::Timing;

const USER: &str = "me@example.org";
const PORT: u16 = 43143;
const PORT_TLS: u16 = 43993;

struct Dovecot(String);

impl Drop for Dovecot {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "-f", "-v", &self.0])
            .output();
    }
}

fn docker(args: &[&str], input: &[u8]) -> String {
    let mut child = Command::new("docker")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("docker is installed");
    child.stdin.take().unwrap().write_all(input).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "docker {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

impl Dovecot {
    fn start() -> Dovecot {
        let name = "opentelex-sync-dovecot".to_owned();
        let _ = Command::new("docker")
            .args(["rm", "-f", "-v", &name])
            .output();
        let (plain, tls) = (
            format!("127.0.0.1:{PORT}:31143"),
            format!("127.0.0.1:{PORT_TLS}:31993"),
        );
        let image = "dovecot/dovecot:2.4.5";
        docker(
            &[
                "run",
                "-d",
                "--name",
                &name,
                "-e",
                "USER_PASSWORD=secret",
                "-p",
                &plain,
                "-p",
                &tls,
                image,
            ],
            b"",
        );
        Dovecot(name)
    }
    fn adm(&self, args: &[&str], input: &[u8]) -> String {
        docker(
            &[&["exec", "-i", &self.0, "/dovecot/bin/doveadm"], args].concat(),
            input,
        )
    }
    fn save(&self, mailbox: &str, raw: &[u8]) {
        self.adm(&["save", "-u", USER, "-m", mailbox], raw);
    }
    /// One line per message: its subject and flags.
    fn see(&self, mailbox: &str) -> Vec<String> {
        let out = self.adm(
            &[
                "-f",
                "tab",
                "fetch",
                "-u",
                USER,
                "hdr.subject flags",
                "mailbox",
                mailbox,
            ],
            b"",
        );
        out.lines().skip(1).map(str::to_owned).collect()
    }
    /// The messages themselves, oldest first.
    fn raw(&self, mailbox: &str) -> Vec<String> {
        let out = self.adm(
            &[
                "-f", "json", "fetch", "-u", USER, "text", "mailbox", mailbox,
            ],
            b"",
        );
        let all: Vec<serde_json::Value> = serde_json::from_str(&out).unwrap();
        all.iter()
            .map(|m| {
                m["text"]
                    .as_str()
                    .unwrap()
                    .replace("\r\n", "\n")
                    .replace('\n', "\r\n")
            })
            .collect()
    }
    fn drafts(&self) -> Vec<String> {
        let mut all: Vec<_> = self
            .raw("Drafts")
            .iter()
            .map(|raw| opentelex_mime::parse(raw.as_bytes()).text)
            .collect();
        all.sort();
        all
    }
    async fn ready(&self, server: &ServerSettings) {
        let start = Instant::now();
        while let Err(e) = crate::verify(server, &good()).await {
            assert!(start.elapsed().as_secs() < 30, "{e}");
            pause(300).await;
        }
    }
}

fn good() -> Credential {
    Credential::Password("secret".into())
}

/// Dovecot makes its own certificate, which only Proton Bridge may do.
fn server(smtp: u16, security: Security) -> ServerSettings {
    let mut server = settings(
        if security == Security::Tls {
            PORT_TLS
        } else {
            PORT
        },
        smtp,
    );
    server.provider = "proton".into();
    server.imap.security = security;
    server
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn dovecot() {
    let _ = env_logger::builder().is_test(true).try_init();
    let dovecot = Dovecot::start();
    let smtp = FakeSmtp::start().await;
    let tls = server(smtp.port, Security::Tls);
    let starttls = server(smtp.port, Security::StartTls);
    dovecot.ready(&tls).await;

    // Signing in.
    crate::verify(&starttls, &good()).await.unwrap();
    for server in [&tls, &starttls] {
        let e = crate::verify(server, &Credential::Password("wrong".into()))
            .await
            .unwrap_err();
        assert!(matches!(e, Error::Auth(_)), "{e}");
        let stranger = ServerSettings {
            provider: "imap".into(),
            ..server.clone()
        };
        let e = crate::verify(&stranger, &good()).await.unwrap_err();
        assert!(e.to_string().contains("could not be verified"), "{e}");
    }
    let plain = server(smtp.port, Security::None);
    let e = crate::verify(&plain, &good()).await.unwrap_err();
    assert!(e.to_string().contains("does not accept passwords"), "{e}");

    // Something to sync.
    for name in ["Archive", "Work", "Work/Zoë & Co"] {
        dovecot.adm(&["mailbox", "create", "-u", USER, name], b"");
    }
    let mut seed = Client::connect(&tls, &CancellationToken::new(), Duration::from_secs(30))
        .await
        .unwrap();
    seed.login(USER, &good()).await.unwrap();
    for n in 1..=1000 {
        seed.append("INBOX", "", &mail(&format!("m{n}"), &format!("Mail {n}")))
            .await
            .unwrap();
    }
    let mut huge = mail("huge", "Huge");
    while huge.len() < 33 * 1024 * 1024 {
        huge.extend_from_slice(
            b"0123456789012345678901234567890123456789012345678901234567890123456789\r\n",
        );
    }
    seed.append("INBOX", "\\Seen", &huge).await.unwrap();
    seed.append("Work", "\\Flagged", &mail("w1", "Project"))
        .await
        .unwrap();
    seed.logout().await;

    let mut rig = Rig::new();
    rig.timing = Timing {
        others: Duration::from_secs(2),
        ..Timing::default()
    };
    let id = rig.account(USER, &starttls, &[good()]);
    let start = Instant::now();
    rig.start();
    wait("first mail", 20, || rig.threads(id, "INBOX").len() >= 50).await;
    println!("first mail after {:?}", start.elapsed());
    wait("everything", 90, || rig.complete(id)).await;
    println!("1000 messages after {:?}", start.elapsed());
    assert_eq!(rig.threads(id, "INBOX").len(), 1001);
    let huge = rig
        .store
        .thread(rig.thread(id, "INBOX", "Huge").id)
        .unwrap();
    assert!(
        huge.messages[0]
            .text
            .starts_with("This message is too large")
    );
    assert!(huge.messages[0].text.contains("0123456789"));
    assert!(rig.thread(id, "Work", "Project").starred);
    let folders = rig.store.folders().unwrap();
    let role = |role| {
        folders
            .iter()
            .find(|f| f.role == role)
            .map(|f| f.name.clone())
            .unwrap_or_default()
    };
    assert_eq!(role(FolderRole::Drafts), "Drafts");
    assert_eq!(role(FolderRole::Sent), "Sent");
    assert_eq!(role(FolderRole::Trash), "Trash");
    assert_eq!(role(FolderRole::Archive), "Archive");
    assert!(
        folders.iter().any(|f| f.name == "Work/Zoë & Co"),
        "{folders:?}"
    );
    assert!(rig.announced().is_empty());

    // New mail through IDLE: polling alone would take a minute.
    pause(3000).await;
    let start = Instant::now();
    dovecot.save("INBOX", &mail("fresh", "Fresh"));
    wait("new mail", 10, || !rig.announced().is_empty()).await;
    println!("new mail after {:?}", start.elapsed());
    assert_eq!(
        rig.store.message(rig.announced()[0]).unwrap().subject,
        "Fresh"
    );

    // Changes made elsewhere.
    dovecot.adm(
        &[
            "flags",
            "add",
            "-u",
            USER,
            "\\Seen \\Flagged",
            "mailbox",
            "INBOX",
            "subject",
            "Fresh",
        ],
        b"",
    );
    wait("flags", 10, || {
        let fresh = rig.thread(id, "INBOX", "Fresh");
        fresh.starred && !fresh.unread
    })
    .await;
    dovecot.adm(
        &[
            "expunge", "-u", USER, "mailbox", "INBOX", "subject", "Fresh",
        ],
        b"",
    );
    wait("deletion", 10, || {
        !rig.subjects(id, "INBOX").contains(&"Fresh".to_owned())
    })
    .await;

    // Changes made here.
    let thread = |subject| rig.thread(id, "INBOX", subject).id;
    let (star, archive, trash) = (thread("Mail 1"), thread("Mail 2"), thread("Mail 3"));
    let question = rig.store.thread(thread("Mail 4")).unwrap().messages[0].id;
    rig.store.apply(&[star], &ThreadAction::Star).unwrap();
    rig.store.apply(&[archive], &ThreadAction::Archive).unwrap();
    rig.store.apply(&[trash], &ThreadAction::Read).unwrap();
    rig.store.apply(&[trash], &ThreadAction::Trash).unwrap();
    rig.engine().wake();
    wait("moves", 10, || {
        dovecot.see("Archive") == ["Mail 2\t"] && dovecot.see("Trash") == ["Mail 3\t\\Seen"]
    })
    .await;
    let first = |n: usize| dovecot.see("INBOX").into_iter().nth(n).unwrap();
    assert_eq!(first(0), "Mail 1\t\\Flagged");
    assert_eq!(first(1), "Mail 4\t");
    rig.store.apply(&[archive], &ThreadAction::Inbox).unwrap();
    rig.engine().wake();
    wait("undo", 10, || dovecot.see("Archive").is_empty()).await;
    pause(3000).await;
    assert_eq!(rig.threads(id, "INBOX").len(), 1000);
    assert_eq!(rig.announced().len(), 1);

    // Sending.
    rig.send(id, "Re: Mail 4", Some(question));
    rig.engine().wake();
    wait("copy in Sent", 10, || {
        dovecot.see("Sent") == ["Re: Mail 4\t\\Seen"]
    })
    .await;
    wait("answered", 10, || first(1) == "Mail 4\t\\Answered").await;
    wait("copy here", 10, || rig.subjects(id, "Sent").len() == 1).await;
    assert_eq!(smtp.mail.lock().unwrap().len(), 1);
    assert!(rig.store.outbox().unwrap().is_empty());

    drafts(&dovecot, &mut rig, id).await;

    // A mailbox that is not the one it was.
    dovecot.adm(&["mailbox", "delete", "-u", USER, "Work/Zoë & Co"], b"");
    dovecot.adm(&["mailbox", "delete", "-u", USER, "Work"], b"");
    dovecot.adm(&["mailbox", "create", "-u", USER, "Work"], b"");
    dovecot.save("Work", &mail("w2", "Another project"));
    rig.engine().sync_now(None);
    wait("the new Work", 10, || {
        rig.subjects(id, "Work") == ["Another project"]
    })
    .await;
    let zoe = |f: &Folder| f.name.contains("Zoë");
    wait("the deleted folder", 10, || {
        !rig.store.folders().unwrap().iter().any(zoe)
    })
    .await;

    // The server goes away and comes back.
    docker(&["stop", "-t", "2", &dovecot.0], b"");
    wait("offline", 30, || rig.status(id).0 == "error").await;
    println!("offline: {:?}", rig.status(id).1);
    docker(&["start", &dovecot.0], b"");
    dovecot.ready(&tls).await;
    dovecot.save("INBOX", &mail("back", "Back again"));
    rig.engine().sync_now(None);
    wait("recovery", 10, || rig.status(id) == ("idle".into(), None)).await;
    wait("mail from meanwhile", 10, || rig.announced().len() == 2).await;

    // A network that swallows everything, as after sleep.
    docker(&["pause", &dovecot.0], b"");
    let start = Instant::now();
    rig.stop().await;
    println!("stopped in {:?}", start.elapsed());
    assert!(start.elapsed().as_secs() < 3);
    docker(&["unpause", &dovecot.0], b"");
}

async fn drafts(dovecot: &Dovecot, rig: &mut Rig, id: i64) {
    let store = rig.store.clone();
    let here = || {
        let mut all: Vec<_> = store
            .drafts()
            .unwrap()
            .into_iter()
            .map(|d| d.body)
            .collect();
        all.sort();
        all
    };
    let ids = || {
        let mut ids: Vec<_> = store.drafts().unwrap().iter().map(|d| d.id).collect();
        ids.sort_unstable();
        ids
    };
    // Saved and closed.
    let edit = |draft: &Draft, text: &str| {
        let body = text.into();
        let draft = Draft {
            body,
            ..draft.clone()
        };
        let saved = store.save_draft(&draft).unwrap();
        store.save_draft(&saved).unwrap()
    };
    let agree = async |what: &str, expected: &[&str]| {
        let start = Instant::now();
        while here() != expected || dovecot.drafts() != expected {
            let sides = (here(), dovecot.drafts());
            assert!(
                start.elapsed().as_secs() < 20,
                "{what}: here and there {sides:?}"
            );
            pause(200).await;
        }
        // And it stays like that.
        pause(2500).await;
        assert_eq!(here(), expected, "{what}, here");
        assert_eq!(dovecot.drafts(), expected, "{what}, there");
        println!("drafts, {what}: {expected:?}");
    };
    let written = |name: &str, text: &str| {
        format!(
            "To: ann@example.org\r\nSubject: Garden\r\nMessage-ID: <{name}@example.org>\r\n\r\n{text}\r\n"
        )
    };

    // Up, and replaced.
    let person = |email: &str| Address {
        name: String::new(),
        email: email.into(),
    };
    let new = Draft {
        account_id: id,
        to: vec![person("you@example.org")],
        bcc: vec![person("secret@example.org")],
        subject: "Plan".into(),
        ..Default::default()
    };
    let draft = edit(&new, "One");
    agree("upload", &["One"]).await;
    let seen = dovecot.see("Drafts").remove(0);
    assert!(
        seen.starts_with("Plan\t") && seen.contains("\\Draft") && seen.contains("\\Seen"),
        "{seen}"
    );
    let draft = edit(&draft, "Two");
    agree("edit", &["Two"]).await;

    // Written and deleted elsewhere.
    dovecot.save("Drafts", written("d1", "Elsewhere").as_bytes());
    agree("written there", &["Elsewhere", "Two"]).await;
    let there = ["mailbox", "Drafts", "subject", "Garden"];
    dovecot.adm(&[&["expunge", "-u", USER], &there[..]].concat(), b"");
    assert_eq!(dovecot.drafts(), ["Two"]);
    agree("deleted there", &["Two"]).await;

    // Changed on both sides.
    rig.stop().await;
    edit(&draft, "Mine");
    let key = opentelex_mime::parse_draft(dovecot.raw("Drafts")[0].as_bytes()).key;
    let theirs = format!(
        "X-Opentelex-Draft: {}\r\n{}",
        key.unwrap(),
        written("d2", "Theirs")
    );
    dovecot.save("Drafts", theirs.as_bytes());
    rig.start();
    agree("changed on both sides", &["Mine", "Theirs"]).await;

    // The folder is rebuilt with the same drafts, in another order.
    let before = ids();
    rig.stop().await;
    let all = dovecot.raw("Drafts");
    let folder = rig.folder(id, "Drafts").unwrap().id;
    let validity = store.folder_state(folder).unwrap().uid_validity;
    dovecot.adm(&["mailbox", "delete", "-u", USER, "Drafts"], b"");
    pause(1100).await;
    dovecot.adm(&["mailbox", "create", "-u", USER, "Drafts"], b"");
    for raw in all.iter().rev() {
        dovecot.save("Drafts", raw.as_bytes());
    }
    rig.start();
    wait("the rebuilt folder", 20, || {
        store.folder_state(folder).unwrap().uid_validity != validity
    })
    .await;
    agree("rebuilt", &["Mine", "Theirs"]).await;
    assert_eq!(ids(), before);

    // Sent, and deleted here.
    let find = |text: &str| {
        let all = store.drafts().unwrap();
        all.into_iter().find(|d| d.body == text).unwrap().id
    };
    store
        .queue_send(find("Mine"), crate::session::unix_now())
        .unwrap();
    agree("sent", &["Theirs"]).await;
    let sent = dovecot.raw("Sent").pop().unwrap();
    let head = sent.split_once("\r\n\r\n").unwrap().0.to_lowercase();
    assert!(
        !head.contains("opentelex") && !head.contains("bcc"),
        "{head}"
    );
    store.delete_draft(find("Theirs")).unwrap();
    agree("deleted here", &[]).await;
}
