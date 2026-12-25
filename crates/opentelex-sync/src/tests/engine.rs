//! The whole engine against a server that lives in this process.

use std::sync::Arc;

use opentelex_core::models::*;
use opentelex_core::store::{BulkAction, Include, Store};
use opentelex_core::{Credential, MailAccess};

use super::fake::{FULL, Fake, FakeSmtp, Fault, mail};
use super::{Rig, fast, pause, settings, wait};
use crate::Event;
use crate::session::Timing;

fn password(text: &str) -> Credential {
    Credential::Password(text.into())
}

pub fn without(caps: &[&str]) -> String {
    FULL.split(' ')
        .filter(|c| !caps.contains(c))
        .collect::<Vec<_>>()
        .join(" ")
}

/// One account on a server that is already in sync.
pub async fn synced(
    caps: &str,
    fill: impl FnOnce(&mut super::fake::World),
) -> (Fake, FakeSmtp, Rig, i64) {
    let _ = env_logger::builder().is_test(true).try_init();
    let fake = Fake::start(caps).await;
    let smtp = FakeSmtp::start().await;
    fill(&mut fake.lock());
    let mut rig = Rig::new();
    let id = rig.account(
        "me@example.org",
        &settings(fake.port, smtp.port),
        &[password("secret")],
    );
    rig.start();
    wait("first sync", 20, || rig.complete(id)).await;
    (fake, smtp, rig, id)
}

#[tokio::test(flavor = "multi_thread")]
async fn first_sync_takes_the_newest_first_and_stays_quiet() {
    let (fake, _smtp, mut rig, id) = synced(FULL, |w| {
        for n in 1..=330 {
            w.put("INBOX", mail(&format!("m{n}"), &format!("Mail {n}")), &[]);
        }
        w.put("Archive", mail("a1", "Filed"), &["\\Seen"]);
        w.put("INBOX", mail("dead", "Deleted"), &["\\Deleted"]);
    })
    .await;
    assert_eq!(rig.threads(id, "INBOX").len(), 330);
    assert_eq!(rig.subjects(id, "Archive"), ["Filed"]);
    assert!(rig.announced().is_empty(), "a first sync announces nothing");
    {
        let world = fake.lock();
        let bodies: Vec<&String> = world
            .log
            .iter()
            .filter(|l| l.contains("BODY.PEEK[]"))
            .collect();
        assert_eq!(bodies[0], "UID FETCH 282:330 (UID FLAGS BODY.PEEK[])");
        // Four batches of the inbox, the archive, then what is left.
        assert!(bodies[4].starts_with("UID FETCH 1 "), "{}", bodies[4]);
        assert!(bodies[5].starts_with("UID FETCH 82:131 "), "{}", bodies[5]);
        assert_eq!(world.count("BODY.PEEK[]"), 8);
    }
    let changed = rig
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|e| matches!(e, Event::MailChanged))
        .count();
    assert!(changed <= 8, "{changed} events for one sync");

    fake.lock().put("INBOX", mail("new", "Fresh"), &[]);
    fake.lock()
        .put("INBOX", mail("read", "Read elsewhere"), &["\\Seen"]);
    wait("new mail", 5, || rig.threads(id, "INBOX").len() == 332).await;
    wait("announcement", 5, || !rig.announced().is_empty()).await;
    pause(700).await;
    let ids = rig.announced();
    assert_eq!(ids.len(), 1);
    assert_eq!(rig.store.message(ids[0]).unwrap().subject, "Fresh");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn follows_other_clients() {
    for caps in [
        FULL.to_owned(),
        without(&["CONDSTORE"]),
        without(&["CONDSTORE", "IDLE"]),
    ] {
        let (fake, _smtp, mut rig, id) = synced(&caps, |w| {
            for n in 1..=5 {
                w.put("INBOX", mail(&format!("m{n}"), &format!("Mail {n}")), &[]);
            }
        })
        .await;
        fake.lock().flag("INBOX", 2, "\\Seen", true);
        fake.lock().flag("INBOX", 3, "\\Flagged", true);
        wait("flags", 5, || {
            !rig.thread(id, "INBOX", "Mail 2").unread && rig.thread(id, "INBOX", "Mail 3").starred
        })
        .await;
        fake.lock().boxes.get_mut("INBOX").unwrap().mail.remove(&4);
        fake.lock().flag("INBOX", 5, "\\Deleted", true);
        wait("deletions", 5, || {
            rig.subjects(id, "INBOX") == ["Mail 1", "Mail 2", "Mail 3"]
        })
        .await;
        assert_eq!(
            fake.lock().count("BODY.PEEK[]"),
            1,
            "nothing is downloaded twice"
        );
        rig.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn replays_changes() {
    let (fake, _smtp, mut rig, id) = synced(FULL, |w| {
        for n in 1..=3 {
            w.put("INBOX", mail(&format!("m{n}"), &format!("Mail {n}")), &[]);
        }
    })
    .await;
    // As opentelex-mcp would: through a store of its own, without a wake-up call.
    let other = Store::open(&rig.dir.path().join("opentelex.db")).unwrap();
    let star = rig.thread(id, "INBOX", "Mail 1").id;
    let archive = rig.thread(id, "INBOX", "Mail 2").id;
    other.apply(&[star], &ThreadAction::Star).unwrap();
    other.apply(&[star], &ThreadAction::Read).unwrap();
    other.apply(&[archive], &ThreadAction::Archive).unwrap();
    wait("replay", 5, || fake.lock().mail("Archive").len() == 1).await;
    wait("flags", 5, || {
        fake.lock().mail("INBOX")[&1].flags.len() == 2
    })
    .await;
    pause(600).await;
    assert_eq!(rig.subjects(id, "INBOX"), ["Mail 1", "Mail 3"]);
    assert_eq!(rig.subjects(id, "Archive"), ["Mail 2"]);
    // COPYUID told where it went, so there was no need to look.
    assert_eq!(fake.lock().count("BODY.PEEK[]"), 1);
    // And back again.
    rig.store.apply(&[archive], &ThreadAction::Inbox).unwrap();
    rig.engine().wake();
    wait("undo", 5, || fake.lock().mail("Archive").is_empty()).await;
    pause(600).await;
    assert_eq!(rig.subjects(id, "INBOX"), ["Mail 1", "Mail 2", "Mail 3"]);
    assert!(
        rig.announced().is_empty(),
        "moving mail back is not new mail"
    );
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn moves_without_move_never_expunge_everything() {
    for caps in [
        without(&["MOVE"]),
        without(&["MOVE", "UIDPLUS", "IDLE", "CONDSTORE"]),
    ] {
        let (fake, _smtp, mut rig, id) = synced(&caps, |w| {
            for n in 1..=3 {
                w.put("INBOX", mail(&format!("m{n}"), &format!("Mail {n}")), &[]);
            }
            // Marked by another client that has not expunged yet.
            w.put("INBOX", mail("other", "Marked"), &["\\Deleted"]);
        })
        .await;
        let thread = rig.thread(id, "INBOX", "Mail 2").id;
        rig.store.apply(&[thread], &ThreadAction::Trash).unwrap();
        rig.engine().wake();
        wait("copy", 5, || fake.lock().mail("Trash").len() == 1).await;
        pause(800).await;
        {
            let world = fake.lock();
            assert!(
                world.mail("INBOX").contains_key(&4),
                "the other client's message survives"
            );
            assert!(world.log.iter().all(|l| l != "EXPUNGE" && l != "CLOSE"));
            assert_eq!(
                world.mail("INBOX").contains_key(&2),
                !caps.contains("UIDPLUS")
            );
        }
        assert_eq!(rig.subjects(id, "INBOX"), ["Mail 1", "Mail 3"]);
        assert_eq!(rig.subjects(id, "Trash"), ["Mail 2"]);
        rig.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_copy_reply_leaves_one_copy() {
    for fault in ["UID COPY", "\\Deleted", "UID EXPUNGE"] {
        let (fake, _smtp, mut rig, id) = synced(&without(&["MOVE"]), |w| {
            w.put("INBOX", mail("m1", "Mail 1"), &[]);
            w.put("INBOX", mail("m2", "Mail 2"), &[]);
            w.fault(fault, Fault::DropAfter, 1);
        })
        .await;
        let thread = rig.thread(id, "INBOX", "Mail 2").id;
        rig.store.apply(&[thread], &ThreadAction::Archive).unwrap();
        rig.engine().wake();
        wait("move", 10, || {
            let world = fake.lock();
            !world.mail("INBOX").contains_key(&2) && world.connections >= 2
        })
        .await;
        pause(500).await;
        assert_eq!(
            fake.lock().mail("Archive").len(),
            1,
            "after losing the reply to {fault}"
        );
        assert_eq!(rig.subjects(id, "Archive"), ["Mail 2"]);
        assert_eq!(rig.subjects(id, "INBOX"), ["Mail 1"]);
        rig.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_change_is_taken_back() {
    let (fake, _smtp, mut rig, id) = synced(FULL, |w| {
        w.put("INBOX", mail("m1", "Mail 1"), &[]);
        w.put("INBOX", mail("m2", "Mail 2"), &[]);
        w.fault("UID MOVE 1 ", Fault::Say("NO [CANNOT] not allowed"), 99);
        w.fault("UID MOVE 2 ", Fault::Say("NO [UNAVAILABLE] later"), 1);
    })
    .await;
    let threads = ["Mail 1", "Mail 2"].map(|s| rig.thread(id, "INBOX", s).id);
    rig.store
        .apply(&threads[..1], &ThreadAction::Archive)
        .unwrap();
    assert!(rig.subjects(id, "INBOX") == ["Mail 2"]);
    rig.engine().wake();
    wait("undo", 5, || {
        rig.subjects(id, "INBOX") == ["Mail 1", "Mail 2"]
    })
    .await;
    assert_eq!(fake.lock().count("UID MOVE 1 "), 1);
    assert_eq!(rig.status(id).0, "idle");

    rig.store
        .apply(&threads[1..], &ThreadAction::Archive)
        .unwrap();
    rig.engine().wake();
    wait("second try", 40, || fake.lock().mail("Archive").len() == 1).await;
    assert_eq!(fake.lock().count("UID MOVE 2 "), 2);
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rebuilt_mailbox_is_read_again() {
    let (fake, _smtp, mut rig, id) = synced(FULL, |w| {
        w.put("INBOX", mail("m1", "Old 1"), &[]);
        w.put("INBOX", mail("m2", "Kept"), &[]);
    })
    .await;
    {
        let mut world = fake.lock();
        world.boxes.remove("INBOX");
        world.add_box("INBOX", "");
        world.boxes.get_mut("INBOX").unwrap().validity = 2000;
        world.put("INBOX", mail("m2", "Kept"), &[]);
        world.put("INBOX", mail("m3", "Other"), &[]);
    }
    rig.engine().sync_now(Some(id));
    wait("resync", 5, || {
        rig.subjects(id, "INBOX") == ["Kept", "Other"]
    })
    .await;
    pause(600).await;
    assert!(
        rig.announced().is_empty(),
        "old mail with new numbers is not new"
    );
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn survives_broken_connections() {
    let (fake, _smtp, mut rig, id) = synced(FULL, |w| {
        for n in 1..=120 {
            w.put("INBOX", mail(&format!("m{n}"), &format!("Mail {n}")), &[]);
        }
        w.fault("BODY.PEEK[]", Fault::Cut, 2);
        w.fault("LIST", Fault::Drop, 1);
        w.fault("UID SEARCH", Fault::Cut, 1);
    })
    .await;
    assert_eq!(rig.threads(id, "INBOX").len(), 120);
    assert_eq!(fake.lock().connections, 5);
    assert!(rig.announced().is_empty());
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn one_poisonous_message_does_not_stop_the_rest() {
    let (fake, _smtp, mut rig, id) = synced(FULL, |w| {
        for n in 1..=9 {
            w.put("INBOX", mail(&format!("m{n}"), &format!("Mail {n}")), &[]);
        }
        // Whenever message 5 is part of a download, alone or not.
        for set in ["1:9", "5"] {
            w.fault(
                &format!("UID FETCH {set} (UID FLAGS BODY.PEEK[])"),
                Fault::Cut,
                99,
            );
        }
    })
    .await;
    assert_eq!(rig.threads(id, "INBOX").len(), 9);
    let thread = rig
        .store
        .thread(rig.thread(id, "INBOX", "Mail 5").id)
        .unwrap();
    assert!(
        thread.messages[0]
            .text
            .contains("could not be downloaded in full"),
        "{}",
        thread.messages[0].text
    );
    assert!(thread.messages[0].text.contains("Body of Mail 5"));
    drop(fake);
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn huge_messages_come_without_attachments() {
    let huge = |id, subject| {
        let mut raw = mail(id, subject);
        raw.resize(32 * 1024 * 1024, b'x');
        raw
    };
    let (fake, _smtp, mut rig, id) = synced(FULL, |w| {
        w.put("INBOX", huge("h1", "Honest"), &[]);
        let liar = w.put("INBOX", huge("h2", "Liar"), &[]);
        w.boxes
            .get_mut("INBOX")
            .unwrap()
            .mail
            .get_mut(&liar)
            .unwrap()
            .size = Some(1000);
        w.put("INBOX", mail("m3", "Small"), &[]);
    })
    .await;
    assert_eq!(rig.subjects(id, "INBOX"), ["Honest", "Liar", "Small"]);
    let text = |subject| {
        let thread = rig
            .store
            .thread(rig.thread(id, "INBOX", subject).id)
            .unwrap();
        thread.messages[0].text.clone()
    };
    assert!(
        text("Honest").starts_with("This message is too large to download (32 MB)"),
        "{}",
        text("Honest")
    );
    assert!(
        text("Liar").contains("could not be downloaded in full")
            && text("Liar").contains("Body of Liar")
    );
    assert!(!text("Small").contains("download"));
    assert_eq!(fake.lock().count("UID FETCH 1 (UID FLAGS BODY.PEEK[])"), 0);
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn rejected_passwords_are_tried_once() {
    let fake = Fake::start(FULL).await;
    fake.lock().put("INBOX", mail("m1", "Mail 1"), &[]);
    let mut rig = Rig::new();
    let id = rig.account(
        "me@example.org",
        &settings(fake.port, 1),
        &[password("wrong")],
    );
    rig.start();
    wait("status", 5, || rig.status(id).0 == "auth").await;
    rig.engine().wake();
    pause(1000).await;
    assert_eq!(fake.lock().count("AUTHENTICATE"), 1, "no retry loop");
    assert!(rig.status(id).1.unwrap().contains("Invalid credentials"));

    rig.creds
        .list
        .lock()
        .unwrap()
        .insert(id, [password("secret")].into());
    rig.engine().add_account(id);
    wait("sync", 5, || rig.complete(id)).await;
    assert_eq!(rig.status(id), ("idle".into(), None));
    assert_eq!(rig.subjects(id, "INBOX"), ["Mail 1"]);
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_token_is_refreshed_once() {
    let bearer = |t: &str| Credential::Bearer(t.into());
    let fake = Fake::start(FULL).await;
    let mut rig = Rig::new();
    let good = rig.account(
        "me@example.org",
        &settings(fake.port, 1),
        &[bearer("old"), bearer("secret")],
    );
    rig.start();
    wait("sync", 5, || rig.complete(good)).await;
    assert_eq!(*rig.creds.invalidated.lock().unwrap(), [good]);
    let bad = rig.account(
        "you@example.org",
        &settings(fake.port, 1),
        &[bearer("revoked")],
    );
    rig.engine().add_account(bad);
    wait("status", 5, || rig.status(bad).0 == "auth").await;
    pause(600).await;
    assert_eq!(*rig.creds.invalidated.lock().unwrap(), [good, bad]);
    assert_eq!(fake.lock().count("AUTHENTICATE XOAUTH2"), 4);
    assert_eq!(rig.status(good).0, "idle");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn accounts_do_not_wait_for_each_other() {
    let (good, hanging) = (Fake::start(FULL).await, Fake::start(FULL).await);
    good.lock().put("INBOX", mail("m1", "Mail 1"), &[]);
    hanging.lock().fault("SELECT", Fault::Hang, 99);
    let mut rig = Rig::new();
    rig.timing.silence = std::time::Duration::from_secs(1);
    let a = rig.account(
        "a@example.org",
        &settings(hanging.port, 1),
        &[password("secret")],
    );
    let b = rig.account(
        "b@example.org",
        &settings(good.port, 1),
        &[password("secret")],
    );
    // Nothing listens here.
    let c = rig.account("c@example.org", &settings(1, 1), &[password("secret")]);
    rig.start();
    wait("the good one", 1, || rig.complete(b)).await;
    wait("errors", 10, || {
        rig.status(a).0 == "error" && rig.status(c).0 == "error"
    })
    .await;
    assert!(rig.status(a).1.unwrap().contains("stopped answering"));
    assert_eq!(rig.status(b).0, "idle");
    // Recovers once the server does.
    hanging.lock().faults.clear();
    rig.engine().sync_now(Some(a));
    wait("recovery", 5, || {
        rig.complete(a) && rig.status(a).1.is_none()
    })
    .await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn resumes_where_it_stopped() {
    let fake = Fake::start(FULL).await;
    for n in 1..=600 {
        fake.lock()
            .put("INBOX", mail(&format!("m{n}"), &format!("Mail {n}")), &[]);
    }
    let mut rig = Rig::new();
    rig.timing.pause = std::time::Duration::from_secs(60);
    let id = rig.account(
        "me@example.org",
        &settings(fake.port, 1),
        &[password("secret")],
    );
    rig.start();
    wait("the first part", 10, || {
        rig.status(id).0 == "idle" && rig.threads(id, "INBOX").len() == 250
    })
    .await;
    let start = std::time::Instant::now();
    rig.stop().await;
    assert!(start.elapsed().as_secs() < 2);
    let before = rig.threads(id, "INBOX").len();
    assert_eq!(before, 250);
    fake.lock().log.clear();
    fake.lock().put("INBOX", mail("late", "While away"), &[]);

    rig.timing.pause = std::time::Duration::from_millis(5);
    rig.start();
    wait("the rest", 20, || {
        rig.complete(id) && rig.threads(id, "INBOX").len() == 601
    })
    .await;
    let bodies: Vec<String> = fake
        .lock()
        .log
        .iter()
        .filter(|l| l.contains("BODY.PEEK[]"))
        .cloned()
        .collect();
    assert!(
        bodies[0].starts_with("UID FETCH 601 ") && bodies[1].starts_with("UID FETCH 301:350 "),
        "{bodies:?}"
    );
    assert_eq!(bodies.len(), 8);
    wait("announcement", 5, || rig.announced().len() == 1).await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_short_search_reply_deletes_nothing() {
    let (fake, _smtp, mut rig, id) = synced(&without(&["IDLE"]), |w| {
        for n in 1..=5 {
            w.put("INBOX", mail(&format!("m{n}"), &format!("Mail {n}")), &[]);
        }
        w.fault("UID SEARCH ALL", Fault::Say("OK but without any result"), 1);
    })
    .await;
    wait("the odd reply", 5, || fake.lock().faults[0].2 == 0).await;
    pause(300).await;
    assert_eq!(rig.threads(id, "INBOX").len(), 5);
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn gmail_all_mail_only_adds_what_is_filed() {
    let caps = format!("{FULL} X-GM-EXT-1");
    let (fake, _smtp, mut rig, id) = synced(&caps, |w| {
        w.boxes.remove("Archive");
        w.add_box("[Gmail]/All Mail", "\\All");
        w.add_box("[Gmail]/Starred", "\\Flagged");
        w.put("INBOX", mail("m1", "Inbox"), &[]);
        w.put("Sent", mail("m2", "Sent"), &["\\Seen"]);
        for (n, (subject, label)) in [("Inbox", "\\Inbox"), ("Sent", "\\Sent"), ("Filed", "Work")]
            .into_iter()
            .enumerate()
        {
            let uid = w.put(
                "[Gmail]/All Mail",
                mail(&format!("m{}", n + 1), subject),
                &["\\Seen"],
            );
            w.boxes
                .get_mut("[Gmail]/All Mail")
                .unwrap()
                .mail
                .get_mut(&uid)
                .unwrap()
                .labels = vec![label];
        }
    })
    .await;
    let all = "[Gmail]/All Mail";
    assert_eq!(rig.folder(id, all).unwrap().role, FolderRole::Archive);
    assert!(rig.folder(id, "[Gmail]/Starred").is_none());
    assert_eq!(rig.subjects(id, all), ["Filed"]);
    assert_eq!(fake.lock().count("UID FETCH 3 (UID FLAGS BODY.PEEK[])"), 1);
    // Archived in the browser: its UID in All Mail stays what it was.
    {
        let mut world = fake.lock();
        world.boxes.get_mut("INBOX").unwrap().mail.clear();
        world
            .boxes
            .get_mut(all)
            .unwrap()
            .mail
            .get_mut(&1)
            .unwrap()
            .labels
            .clear();
        world.flag(all, 1, "\\Seen", true);
    }
    rig.engine().sync_now(None);
    wait("archived elsewhere", 5, || {
        rig.subjects(id, "INBOX").is_empty() && rig.subjects(id, all) == ["Filed", "Inbox"]
    })
    .await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claim_that_was_lost_in_line_is_not_sent() {
    let (_fake, smtp, mut rig, id) = synced(FULL, |_| {}).await;
    smtp.replies.lock().unwrap().push("slow");
    rig.send(id, "First", None);
    rig.send(id, "Second", None);
    rig.engine().wake();
    wait("DATA", 5, || smtp.replies.lock().unwrap().is_empty()).await;
    // What the store does with a claim it takes for abandoned.
    let outbox = rig.store.outbox().unwrap();
    let second = outbox
        .iter()
        .find(|i| i.draft.subject == "Second")
        .unwrap()
        .id;
    rig.store
        .fail_send(second, "it may have gone out", None)
        .unwrap();
    wait("the first one", 5, || smtp.mail.lock().unwrap().len() == 1).await;
    pause(700).await;
    assert_eq!(smtp.mail.lock().unwrap().len(), 1);
    let left = rig.store.outbox().unwrap();
    assert_eq!(
        (left.len(), left[0].last_error.as_deref()),
        (1, Some("it may have gone out"))
    );
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mail_goes_out_in_order() {
    let (_fake, smtp, mut rig, id) = synced(FULL, |_| {}).await;
    for n in 1..=9 {
        rig.send(id, &format!("Mail {n}"), None);
    }
    rig.engine().wake();
    wait("sending", 10, || smtp.mail.lock().unwrap().len() == 9).await;
    for (n, raw) in smtp.mail.lock().unwrap().iter().enumerate() {
        let subject = format!("Subject: Mail {}\r\n", n + 1);
        assert!(String::from_utf8_lossy(raw).contains(&subject), "{subject}");
    }
    rig.stop().await;
}

// Partly refused replies

#[tokio::test(flavor = "multi_thread")]
async fn a_partly_refused_fetch_loses_nothing() {
    for (on, reply) in [
        ("RFC822.SIZE", "NO [LIMIT] too many requests"),
        ("RFC822.SIZE", "NO some messages could not be fetched"),
        ("BODY.PEEK[]", "NO [LIMIT] too many requests"),
        ("BODY.PEEK[]", "NO some messages could not be fetched"),
    ] {
        let (_fake, _smtp, mut rig, id) = synced(FULL, |w| {
            for n in 1..=4 {
                w.put("INBOX", mail(&format!("m{n}"), &format!("Mail {n}")), &[]);
            }
            w.fault(on, Fault::Half(reply), 3);
        })
        .await;
        assert_eq!(
            rig.subjects(id, "INBOX"),
            ["Mail 1", "Mail 2", "Mail 3", "Mail 4"],
            "{on} {reply}"
        );
        for thread in rig.threads(id, "INBOX") {
            let text = rig.store.thread(thread.id).unwrap().messages[0]
                .text
                .clone();
            assert!(!text.contains("could not be downloaded"), "{text}");
        }
        rig.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_the_server_never_gives_does_not_block_the_rest() {
    let (fake, _smtp, mut rig, id) = synced(FULL, |w| {
        for n in 1..=4 {
            w.put("INBOX", mail(&format!("m{n}"), &format!("Mail {n}")), &[]);
        }
        w.cursed = Some(3);
    })
    .await;
    assert_eq!(rig.subjects(id, "INBOX"), ["Mail 1", "Mail 2", "Mail 4"]);
    let connections = fake.lock().connections;
    assert!(connections <= 7, "{connections}");
    fake.lock().put("INBOX", mail("m5", "Mail 5"), &[]);
    wait("new mail", 5, || rig.subjects(id, "INBOX").len() == 4).await;
    assert_eq!(fake.lock().connections, connections, "left alone for now");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mail_that_is_missing_here_is_fetched_again() {
    let (fake, _smtp, mut rig, id) = synced(FULL, |w| {
        for n in 1..=3 {
            w.put("INBOX", mail(&format!("m{n}"), &format!("Mail {n}")), &[]);
        }
    })
    .await;
    let inbox = rig.folder(id, "INBOX").unwrap().id;
    rig.store.remove_uids(inbox, &[2]).unwrap();
    fake.lock().put("INBOX", mail("m4", "Mail 4"), &["\\Seen"]);
    wait("the missing one", 5, || {
        rig.subjects(id, "INBOX").len() == 4
    })
    .await;
    assert!(rig.announced().is_empty(), "neither unread and new");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn undeleted_mail_comes_back() {
    for caps in [FULL.to_owned(), without(&["CONDSTORE", "IDLE"])] {
        let (fake, _smtp, mut rig, id) = synced(&caps, |w| {
            for n in 1..=3 {
                w.put("INBOX", mail(&format!("m{n}"), &format!("Mail {n}")), &[]);
            }
        })
        .await;
        fake.lock().flag("INBOX", 2, "\\Deleted", true);
        wait("deletion", 5, || {
            rig.subjects(id, "INBOX") == ["Mail 1", "Mail 3"]
        })
        .await;
        fake.lock().flag("INBOX", 2, "\\Deleted", false);
        wait("undeletion", 5, || {
            rig.subjects(id, "INBOX") == ["Mail 1", "Mail 2", "Mail 3"]
        })
        .await;
        rig.stop().await;
    }
}

// Queued changes and the wrong messages

#[tokio::test(flavor = "multi_thread")]
async fn a_forged_twin_does_not_pass_for_a_copy() {
    let twin = |text: &str| {
        let mut raw = mail("same", "Contract");
        raw.extend_from_slice(text.as_bytes());
        raw
    };
    let (fake, _smtp, mut rig, id) = synced(&without(&["MOVE"]), |w| {
        w.put("INBOX", twin("account 111"), &[]);
        w.put("Archive", twin("account 666"), &["\\Seen"]);
        // Never reaches the mailbox, but that is not known here.
        w.fault("UID COPY", Fault::Drop, 1);
    })
    .await;
    let thread = rig.thread(id, "INBOX", "Contract").id;
    let inbox = rig.folder(id, "INBOX").unwrap().id;
    rig.store.apply(&[thread], &ThreadAction::Archive).unwrap();
    rig.engine().wake();
    wait("move", 10, || fake.lock().mail("INBOX").is_empty()).await;
    {
        let world = fake.lock();
        let genuine = world
            .mail("Archive")
            .values()
            .filter(|m| m.raw == twin("account 111"))
            .count();
        assert_eq!(genuine, 1, "the original was expunged without a copy");
    }
    wait("the end of the move", 5, || {
        rig.store.uids(inbox).unwrap().is_empty()
    })
    .await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn queued_changes_do_not_hit_a_rebuilt_folder() {
    let (fake, _smtp, mut rig, id) = synced(FULL, |w| {
        w.put("INBOX", mail("m1", "Rubbish"), &[]);
    })
    .await;
    let thread = rig.thread(id, "INBOX", "Rubbish").id;
    rig.stop().await;
    rig.store.apply(&[thread], &ThreadAction::Star).unwrap();
    rig.store.apply(&[thread], &ThreadAction::Trash).unwrap();
    {
        let mut world = fake.lock();
        world.add_box("INBOX", "");
        world.boxes.get_mut("INBOX").unwrap().validity = 2000;
        world.put("INBOX", mail("m9", "Precious"), &[]);
    }
    rig.start();
    wait("resync", 5, || rig.subjects(id, "INBOX") == ["Precious"]).await;
    pause(500).await;
    {
        let world = fake.lock();
        assert!(world.mail("Trash").is_empty() && world.mail("INBOX")[&1].flags.is_empty());
        assert_eq!(world.count("UID MOVE") + world.count("UID STORE"), 0);
    }
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn moved_mail_is_not_fetched_back_before_the_replay() {
    let (fake, _smtp, mut rig, id) = synced(FULL, |w| {
        w.put("INBOX", mail("m1", "Filed"), &[]);
        w.fault("UID MOVE", Fault::Say("NO [UNAVAILABLE] later"), 1);
    })
    .await;
    rig.store
        .apply(
            &[rig.thread(id, "INBOX", "Filed").id],
            &ThreadAction::Archive,
        )
        .unwrap();
    rig.engine().wake();
    wait("the refusal", 5, || fake.lock().count("UID MOVE") == 1).await;
    fake.lock().put("INBOX", mail("m2", "New"), &[]);
    wait("a sync", 5, || rig.subjects(id, "INBOX") == ["New"]).await;
    rig.engine().sync_now(None);
    pause(700).await;
    assert_eq!(rig.subjects(id, "INBOX"), ["New"]);
    assert_eq!(rig.subjects(id, "Archive"), ["Filed"]);
    assert_eq!(fake.lock().count("BODY.PEEK[]"), 2);
    rig.stop().await;
}

// Several processes

#[tokio::test(flavor = "multi_thread")]
async fn two_engines_send_a_message_once() {
    let (fake, smtp, mut rig, id) = synced(FULL, |_| {}).await;
    let mut second = Rig::new();
    second.store = Arc::new(Store::open(&rig.dir.path().join("opentelex.db")).unwrap());
    second.creds = rig.creds.clone();
    second.start();
    smtp.replies.lock().unwrap().push("slow");
    for n in 1..=5 {
        rig.send(id, &format!("Mail {n}"), None);
    }
    wait("sending", 10, || rig.store.outbox().unwrap().is_empty()).await;
    pause(300).await;
    assert_eq!(smtp.mail.lock().unwrap().len(), 5);
    wait("copies", 10, || fake.lock().mail("Sent").len() == 5).await;
    second.stop().await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn quiet_when_nothing_happens_and_awake_when_it_does() {
    let fake = Fake::start(FULL).await;
    let smtp = FakeSmtp::start().await;
    fake.lock().put("INBOX", mail("m1", "Mail 1"), &[]);
    let mut rig = Rig::new();
    let minute = std::time::Duration::from_secs(60);
    rig.timing = Timing {
        others: minute,
        inbox: minute,
        ..fast()
    };
    let id = rig.account(
        "me@example.org",
        &settings(fake.port, smtp.port),
        &[password("secret")],
    );
    rig.start();
    wait("sync", 5, || rig.complete(id)).await;
    pause(1200).await;
    rig.events.lock().unwrap().clear();
    let idles = fake.lock().count("IDLE");
    pause(1500).await;
    assert!(
        rig.events.lock().unwrap().is_empty(),
        "{:?}",
        rig.events.lock().unwrap()
    );
    assert_eq!(
        fake.lock().count("IDLE"),
        idles,
        "its own writes do not wake it"
    );

    // Another process acts, and nobody calls `wake`.
    let other = Store::open(&rig.dir.path().join("opentelex.db")).unwrap();
    other
        .apply(&[rig.thread(id, "INBOX", "Mail 1").id], &ThreadAction::Star)
        .unwrap();
    wait("replay out of IDLE", 3, || {
        !fake.lock().mail("INBOX")[&1].flags.is_empty()
    })
    .await;
    let heard = |f: fn(&Event) -> bool| rig.events.lock().unwrap().iter().any(f);
    wait("MailChanged", 2, || {
        heard(|e| matches!(e, Event::MailChanged))
    })
    .await;
    rig.send(id, "Queued elsewhere", None);
    wait("sending", 3, || smtp.mail.lock().unwrap().len() == 1).await;
    wait("OutboxChanged", 2, || {
        heard(|e| matches!(e, Event::OutboxChanged))
    })
    .await;
    rig.stop().await;
}

// Sending

#[tokio::test(flavor = "multi_thread")]
async fn only_the_parent_is_marked_answered() {
    let (fake, _smtp, mut rig, id) = synced(FULL, |w| {
        w.put("INBOX", mail("m1", "Innocent"), &[]);
        w.put("INBOX", mail("xm1", "Similar"), &[]);
        let odd = String::from_utf8(mail("odd", "Odd"))
            .unwrap()
            .replace("<odd@example.org>", "<@>");
        w.put("INBOX", odd.into_bytes(), &[]);
    })
    .await;
    let answered = |uid: u32| fake.lock().mail("INBOX")[&uid].flags.contains("\\Answered");
    for subject in ["Odd", "Innocent"] {
        let parent = rig
            .store
            .thread(rig.thread(id, "INBOX", subject).id)
            .unwrap()
            .messages[0]
            .id;
        rig.send(id, &format!("Re: {subject}"), Some(parent));
    }
    rig.engine().wake();
    wait("marks", 5, || answered(1)).await;
    wait("copies", 5, || fake.lock().mail("Sent").len() == 2).await;
    pause(300).await;
    assert!(!answered(2));
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sends_files_and_marks() {
    let (fake, smtp, mut rig, id) = synced(FULL, |w| {
        w.put("INBOX", mail("m1", "Question"), &[]);
    })
    .await;
    let question = rig
        .store
        .thread(rig.thread(id, "INBOX", "Question").id)
        .unwrap()
        .messages[0]
        .id;
    rig.send(id, "Re: Question", Some(question));
    rig.engine().wake();
    wait("filing", 5, || fake.lock().mail("Sent").len() == 1).await;
    wait("mark", 5, || {
        fake.lock().mail("INBOX")[&1].flags.contains("\\Answered")
    })
    .await;
    wait("local copy", 5, || rig.threads(id, "Sent").len() == 1).await;
    assert!(rig.store.outbox().unwrap().is_empty() && rig.store.drafts().unwrap().is_empty());
    {
        let sent = smtp.mail.lock().unwrap();
        assert_eq!(sent.len(), 1);
        let text = String::from_utf8_lossy(&sent[0]).into_owned();
        assert!(text.contains("In-Reply-To: <m1@example.org>"), "{text}");
        let world = fake.lock();
        let copy = &world.mail("Sent")[&1];
        assert!(copy.flags.contains("\\Seen"));
        assert_eq!(
            String::from_utf8_lossy(&copy.raw),
            text.trim_end_matches(".\r\n")
        );
    }
    assert!(
        rig.events
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e, Event::OutboxChanged))
    );
    assert!(rig.announced().is_empty());
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn trouble_with_sent_never_sends_twice() {
    for (fault, copies) in [
        (Fault::Say("NO [OVERQUOTA] full"), 0),
        (Fault::DropAfter, 1),
        (Fault::Drop, 0),
    ] {
        let forever = matches!(fault, Fault::Say(_));
        let (fake, smtp, mut rig, id) = synced(FULL, |w| {
            w.fault("APPEND", fault, if forever { 99 } else { 1 });
        })
        .await;
        rig.send(id, "Once", None);
        rig.engine().wake();
        wait("sending", 5, || {
            smtp.mail.lock().unwrap().len() == 1 && rig.store.outbox().unwrap().is_empty()
        })
        .await;
        wait("append", 5, || fake.lock().count("APPEND") == 1).await;
        pause(500).await;
        assert_eq!(fake.lock().mail("Sent").len(), copies);
        if !forever {
            // Tried again, but only after looking for the first copy.
            wait("one copy", 15, || {
                fake.lock().count("HEADER Message-ID") == 2 && fake.lock().mail("Sent").len() == 1
            })
            .await;
            pause(300).await;
        }
        assert!(fake.lock().mail("Sent").len() <= 1);
        assert_eq!(smtp.mail.lock().unwrap().len(), 1);
        rig.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_sends_wait_or_stay() {
    let (_fake, smtp, mut rig, id) = synced(FULL, |_| {}).await;
    smtp.replies.lock().unwrap().push("550 never");
    rig.send(id, "Refused", None);
    rig.engine().wake();
    let item = |rig: &Rig| rig.store.outbox().unwrap().first().cloned();
    wait("refusal", 5, || {
        item(&rig).is_some_and(|i| i.last_error.is_some())
    })
    .await;
    pause(500).await;
    assert_eq!(item(&rig).unwrap().attempts, 1, "given up");
    assert!(smtp.mail.lock().unwrap().is_empty());
    let refused = item(&rig).unwrap().id;
    rig.store.cancel_send(refused).unwrap();

    smtp.replies.lock().unwrap().push("451 later");
    rig.send(id, "Delayed", None);
    rig.engine().wake();
    wait("delay", 5, || {
        item(&rig).is_some_and(|i| i.last_error.is_some())
    })
    .await;
    let ahead = item(&rig).unwrap().send_at - crate::session::unix_now();
    assert!((15..=40).contains(&ahead), "next try in {ahead} s");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_lets_mail_on_its_way_arrive() {
    let (_fake, smtp, mut rig, id) = synced(FULL, |_| {}).await;
    smtp.replies.lock().unwrap().push("slow");
    rig.send(id, "First", None);
    rig.send(id, "Second", None);
    rig.engine().wake();
    wait("DATA", 5, || smtp.replies.lock().unwrap().is_empty()).await;
    rig.stop().await;
    assert_eq!(smtp.mail.lock().unwrap().len(), 1);
    let left = rig.store.outbox().unwrap();
    assert_eq!(left.len(), 1, "the second one waits for the next start");
    rig.start();
    wait("the second one", 5, || smtp.mail.lock().unwrap().len() == 2).await;
    wait("empty outbox", 5, || rig.store.outbox().unwrap().is_empty()).await;
    rig.stop().await;
}

// Waiting

#[tokio::test(flavor = "multi_thread")]
async fn idle_is_renewed_and_dead_connections_are_noticed() {
    let fake = Fake::start(FULL).await;
    let mut rig = Rig::new();
    let ms = std::time::Duration::from_millis;
    rig.timing = Timing {
        idle: ms(200),
        others: ms(60_000),
        inbox: ms(60_000),
        silence: ms(500),
        ..fast()
    };
    let id = rig.account(
        "me@example.org",
        &settings(fake.port, 1),
        &[password("secret")],
    );
    rig.start();
    wait("renewals", 5, || fake.lock().count("IDLE") >= 4).await;
    assert_eq!(fake.lock().connections, 1);
    let selects = fake.lock().count("SELECT");
    pause(500).await;
    assert_eq!(
        fake.lock().count("SELECT"),
        selects,
        "nothing changed, so nothing to look at"
    );

    fake.lock().fault("IDLE", Fault::Cut, 1);
    wait("the dead connection", 5, || fake.lock().faults[0].2 == 0).await;
    fake.lock().put("INBOX", mail("m1", "Missed"), &[]);
    wait("reconnection", 5, || {
        rig.subjects(id, "INBOX") == ["Missed"]
    })
    .await;
    assert_eq!(fake.lock().connections, 2);
    wait("calm", 5, || rig.status(id) == ("idle".into(), None)).await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn snoozed_mail_comes_back() {
    let (_fake, _smtp, mut rig, id) = synced(FULL, |w| {
        w.put("INBOX", mail("m1", "Later"), &["\\Seen"]);
    })
    .await;
    let thread = rig.thread(id, "INBOX", "Later").id;
    let until = crate::session::unix_now() + 1;
    rig.store
        .apply(&[thread], &ThreadAction::Snooze { until })
        .unwrap();
    let view = |rig: &Rig| rig.store.threads(&ThreadQuery::default()).unwrap().items;
    assert!(view(&rig).is_empty());
    wait("the end of the snooze", 4, || {
        view(&rig).first().is_some_and(|t| t.unread)
    })
    .await;
    rig.stop().await;
}

// Stopping

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_written_after_removal() {
    let fake = Fake::start(FULL).await;
    for n in 1..=2000 {
        fake.lock()
            .put("INBOX", mail(&format!("m{n}"), &format!("Mail {n}")), &[]);
    }
    let mut rig = Rig::new();
    let id = rig.account(
        "me@example.org",
        &settings(fake.port, 1),
        &[password("secret")],
    );
    rig.start();
    wait("some mail", 10, || rig.threads(id, "INBOX").len() >= 100).await;
    rig.engine().remove_account(id).await;
    let count = rig.threads(id, "INBOX").len();
    let store = Arc::downgrade(&rig.store);
    pause(300).await;
    assert_eq!(rig.threads(id, "INBOX").len(), count);
    rig.store.remove_account(id).unwrap();
    rig.engine().add_account(id);
    pause(200).await;
    assert!(rig.store.accounts().unwrap().is_empty());
    rig.stop().await;
    drop(rig.store);
    assert_eq!(store.strong_count(), 0, "no task is left holding the store");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_folder_is_created_for_an_action() {
    let (fake, _smtp, mut rig, id) = synced(FULL, |w| {
        w.boxes.retain(|name, _| name == "INBOX");
        w.add_box("INBOX/Work", "");
        w.put("INBOX", mail("a", "Keep this"), &["\\Seen"]);
        w.put("INBOX", mail("b", "Drop this"), &["\\Seen"]);
    })
    .await;
    for (subject, action, role, path) in [
        (
            "Keep this",
            ThreadAction::Archive,
            FolderRole::Archive,
            "INBOX/Archive",
        ),
        (
            "Drop this",
            ThreadAction::Trash,
            FolderRole::Trash,
            "INBOX/Trash",
        ),
    ] {
        let ids = [rig.thread(id, "INBOX", subject).id];
        let missing = rig.store.missing_folders(&ids, &action).unwrap();
        assert_eq!(missing, [(id, role)]);
        // Refused: a clear error, and the mail stays.
        fake.lock()
            .fault("CREATE", Fault::Say("NO [NOPERM] not allowed"), 2);
        let e = rig.engine().prepare_folder(id, role).await.unwrap_err();
        let e = e.to_string();
        assert!(
            e.contains("could not be created") && e.contains("not allowed"),
            "{e}"
        );
        assert!(rig.store.apply(&ids, &action).is_err());
        assert!(rig.subjects(id, "INBOX").contains(&subject.to_owned()));

        rig.engine().prepare_folder(id, role).await.unwrap();
        assert!(rig.store.missing_folders(&ids, &action).unwrap().is_empty());
        rig.store.apply(&ids, &action).unwrap();
        wait("the move", 5, || {
            fake.lock()
                .boxes
                .get(path)
                .is_some_and(|b| b.mail.len() == 1)
        })
        .await;
        wait("the folder", 5, || rig.subjects(id, path) == [subject]).await;
    }
    assert!(fake.lock().mail("INBOX").is_empty());
    rig.stop().await;
}

// Changes to many conversations

fn batch(rig: &Rig, action: BulkAction) -> String {
    let query = ThreadQuery {
        search: Some("from:ann".into()),
        ..Default::default()
    };
    let now = crate::session::unix_now();
    let preview = rig
        .store
        .preview_batch(&query, action, Include::default(), now)
        .unwrap();
    let id = preview.id.unwrap();
    rig.store.apply_batch(&id, now).unwrap();
    id
}

#[tokio::test(flavor = "multi_thread")]
async fn a_large_batch_fails_and_recovers_in_portions() {
    let (fake, _smtp, mut rig, id) = synced(FULL, |w| {
        for n in 1..=1000 {
            w.put("INBOX", mail(&format!("m{n}"), &format!("Mail {n}")), &[]);
        }
        w.fault("UID MOVE 1:250 ", Fault::Say("NO [CANNOT] not these"), 1);
        w.fault(
            "UID MOVE 251:500 ",
            Fault::Say("NO [UNAVAILABLE] too many requests"),
            1,
        );
        // Done, but the connection breaks before it says so.
        w.fault("UID MOVE 501:750 ", Fault::DropAfter, 1);
    })
    .await;
    let batch = batch(&rig, BulkAction::Trash);
    let status = || rig.store.batch_status(&batch).unwrap();
    assert_eq!((status().waiting, status().synced), (1000, 0));
    rig.engine().wake();
    wait("the refusal", 10, || status().failed == 250).await;
    assert_eq!(status().failures[0].error, "not these");
    wait("the rest", 60, || {
        let now = status();
        // At no time is more confirmed than the server has.
        assert!(now.synced as usize <= fake.lock().mail("Trash").len());
        now.waiting == 0
    })
    .await;
    let now = status();
    assert_eq!((now.synced, now.failed, now.gone), (750, 250, 0));
    assert_eq!(fake.lock().mail("Trash").len(), 750, "none twice");
    assert_eq!(fake.lock().mail("INBOX").len(), 250);
    assert_eq!(rig.threads(id, "INBOX").len(), 250);

    let undone = rig.store.undo_batch(&batch).unwrap();
    assert_eq!((undone.messages, undone.left), (750, 250));
    rig.engine().wake();
    wait("undo", 30, || status().waiting == 0).await;
    assert_eq!((status().synced, status().failed), (1000, 0));
    assert!(fake.lock().mail("Trash").is_empty());
    assert_eq!(fake.lock().mail("INBOX").len(), 1000);
    assert_eq!(rig.threads(id, "INBOX").len(), 1000);
    assert!(rig.announced().is_empty(), "nothing of it is new mail");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_batch_on_gmail_returns_to_the_inbox() {
    let caps = format!("{FULL} X-GM-EXT-1");
    let (fake, _smtp, mut rig, id) = synced(&caps, |w| {
        w.boxes.remove("Archive");
        w.boxes.remove("Trash");
        w.add_box("[Gmail]/All Mail", "\\All");
        w.add_box("[Gmail]/Trash", "\\Trash");
        for n in 1..=3 {
            let raw = mail(&format!("m{n}"), &format!("Mail {n}"));
            w.put("INBOX", raw.clone(), &[]);
            let uid = w.put("[Gmail]/All Mail", raw, &[]);
            let all = w.boxes.get_mut("[Gmail]/All Mail").unwrap();
            all.mail.get_mut(&uid).unwrap().labels = vec!["\\Inbox"];
        }
    })
    .await;
    for action in [BulkAction::Read, BulkAction::Trash] {
        let batch = batch(&rig, action);
        let status = || rig.store.batch_status(&batch).unwrap();
        rig.engine().wake();
        wait("the change", 10, || status().synced == 3).await;
        let seen = |w: &super::fake::World| {
            let mail = w.mail("INBOX").values();
            mail.filter(|m| m.flags.contains("\\Seen")).count()
        };
        match action {
            BulkAction::Read => assert_eq!(seen(&fake.lock()), 3),
            _ => assert_eq!(fake.lock().mail("[Gmail]/Trash").len(), 3),
        }
        assert_eq!(rig.store.undo_batch(&batch).unwrap().messages, 3);
        rig.engine().wake();
        wait("undo", 10, || status().synced == 3).await;
        assert_eq!(fake.lock().mail("INBOX").len(), 3);
        assert_eq!(seen(&fake.lock()), 0);
        assert_eq!(rig.threads(id, "INBOX").len(), 3);
    }
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn headers_of_older_mail_are_fetched_later() {
    let letter = |n: usize| {
        let mut raw = b"List-Id: <news.example.org>\r\n".to_vec();
        raw.extend(mail(&format!("m{n}"), &format!("Mail {n}")));
        raw
    };
    let (fake, _smtp, mut rig, _) = synced(FULL, |w| {
        for n in 1..=700 {
            let raw = if n % 2 == 0 {
                letter(n)
            } else {
                mail(&format!("m{n}"), &format!("Mail {n}"))
            };
            w.put("INBOX", raw, &[]);
        }
        w.put("Archive", letter(1000), &["\\Seen"]);
    })
    .await;
    let store = rig.store.clone();
    let bulk = || {
        let query = ThreadQuery {
            view: View::All,
            search: Some("is:bulk".into()),
            ..Default::default()
        };
        store.count_threads(&query).unwrap()
    };
    let asked = || fake.lock().count("HEADER.FIELDS (LIST-");
    assert_eq!((bulk(), asked()), (351, 0), "new mail needs no asking");

    // As an earlier version has left it.
    rig.engine.take().unwrap().stop().await;
    let sql = rusqlite::Connection::open(rig.dir.path().join("opentelex.db")).unwrap();
    sql.execute("UPDATE contents SET bulk = NULL", []).unwrap();
    assert_eq!(bulk(), 0);
    let bodies = fake.lock().count("BODY.PEEK[]");
    let (flags, stores) = (fake.lock().mail("INBOX")[&2].flags.clone(), "UID STORE");
    // Interrupted once, and partly refused the next time.
    fake.lock().fault("HEADER.FIELDS (LIST-", Fault::Cut, 1);
    fake.lock().fault(
        "HEADER.FIELDS (LIST-",
        Fault::Half("NO [LIMIT] slow down"),
        1,
    );
    rig.timing.full_scan = std::time::Duration::from_millis(400);
    rig.start();
    wait("the headers", 20, || bulk() == 351).await;
    pause(1000).await;
    let count = asked();
    pause(1000).await;
    assert_eq!(asked(), count, "and then never again");
    {
        let world = fake.lock();
        assert_eq!(
            world.count("BODY.PEEK[]"),
            bodies,
            "nothing is downloaded again"
        );
        assert_eq!(world.count(stores), 0);
        assert_eq!(world.mail("INBOX")[&2].flags, flags);
    }
    rig.stop().await;
}
