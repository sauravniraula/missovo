//! Drafts in both directions, with everything that can go wrong in between.

use opentelex_core::MailAccess;
use opentelex_core::models::*;

use super::engine::{synced, without};
use super::fake::{FULL, Fake, FakeSmtp, Fault, World, mail};
use super::{Rig, pause, wait};
use crate::Event;
use crate::session::unix_now;

const DRAFTS: &str = "Drafts";

async fn with_drafts(caps: &str, fill: impl FnOnce(&mut World)) -> (Fake, FakeSmtp, Rig, i64) {
    synced(caps, |w| {
        w.add_box(DRAFTS, "\\Drafts");
        fill(w);
    })
    .await
}

/// As another mail program writes it.
fn written(id: &str, text: &str) -> Vec<u8> {
    format!(
        "From: me@example.org\r\nTo: ann@example.org\r\nBcc: hidden@example.org\r\nSubject: Plan\r\n\
         Date: Mon, 5 Jan 2026 10:00:00 +0000\r\nMessage-ID: <{id}@example.org>\r\n\r\n{text}\r\n"
    )
    .into_bytes()
}

fn keyed(key: &str, id: &str, text: &str) -> Vec<u8> {
    let head = format!("X-Opentelex-Draft: {key}\r\n");
    [head.as_bytes(), &written(id, text)].concat()
}

const FORMATTED: &str = "From: me@example.org\r\nTo: ann@example.org\r\nSubject: Plan\r\n\
    Message-ID: <rich@example.org>\r\nContent-Type: text/html; charset=utf-8\r\n\r\nSome <b>bold</b> words\r\n";

/// Saves and closes a draft, so that it is uploaded at once.
fn close(rig: &Rig, draft: &Draft) -> Draft {
    let saved = rig.store.save_draft(draft).unwrap();
    rig.store.save_draft(&saved).unwrap()
}

fn compose(rig: &Rig, account: i64, text: &str) -> Draft {
    let person = |email: &str| Address {
        name: String::new(),
        email: email.into(),
    };
    let draft = Draft {
        account_id: account,
        to: vec![person("ann@example.org")],
        bcc: vec![person("secret@example.org")],
        subject: "Plan".into(),
        body: text.into(),
        ..Default::default()
    };
    close(rig, &draft)
}

fn edit(rig: &Rig, draft: &Draft, text: &str) -> Draft {
    let body = text.into();
    close(
        rig,
        &Draft {
            body,
            ..draft.clone()
        },
    )
}

fn texts(rig: &Rig) -> Vec<String> {
    let mut all: Vec<_> = rig
        .store
        .drafts()
        .unwrap()
        .into_iter()
        .map(|d| d.body)
        .collect();
    all.sort();
    all
}

/// What the server shows to other programs.
fn live(fake: &Fake) -> Vec<String> {
    let world = fake.lock();
    let mail = world.mail(DRAFTS).values();
    let mail = mail.filter(|m| !m.flags.contains("\\Deleted"));
    let mut all: Vec<_> = mail.map(|m| opentelex_mime::parse(&m.raw).text).collect();
    all.sort();
    all
}

fn raw(fake: &Fake, uid: u32) -> String {
    String::from_utf8(fake.lock().mail(DRAFTS)[&uid].raw.clone()).unwrap()
}

/// Both sides hold these drafts, once each, and nothing is left to do.
async fn agree(what: &str, fake: &Fake, rig: &Rig, account: i64, expected: &[&str]) {
    let done = || {
        live(fake) == expected
            && texts(rig) == expected
            && rig.store.draft_work(account, unix_now()).unwrap() == (None, None)
    };
    let start = std::time::Instant::now();
    while !done() {
        assert!(
            start.elapsed().as_secs() < 20,
            "{what}: there {:?}, here {:?}\n{}",
            live(fake),
            texts(rig),
            fake.lock().log.join("\n")
        );
        pause(15).await;
    }
    // And it stays like that.
    pause(600).await;
    assert!(
        done(),
        "{what}: there {:?}, here {:?}",
        live(fake),
        texts(rig)
    );
    let world = fake.lock();
    assert!(world.log.iter().all(|l| l != "EXPUNGE" && l != "CLOSE"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_draft_goes_up_and_its_older_copy_goes_away() {
    // With and without being told the UID of the upload.
    for hides in [false, true] {
        let (fake, _smtp, mut rig, id) = with_drafts(FULL, |w| w.hides_append_uid = hides).await;
        let draft = compose(&rig, id, "One");
        agree("upload", &fake, &rig, id, &["One"]).await;
        let first = raw(&fake, 1);
        let head = first.split_once("\r\n\r\n").unwrap().0;
        assert!(head.contains("\r\nX-Opentelex-Draft: "), "{head}");
        assert!(head.contains("\r\nBcc: <secret@example.org>"), "{head}");
        let flags: Vec<_> = fake.lock().mail(DRAFTS)[&1].flags.iter().cloned().collect();
        assert_eq!(flags, ["\\Draft", "\\Seen"]);
        // An open editor saves on top of the version it knows.
        assert_eq!(
            rig.store.draft(draft.id).unwrap().updated_at,
            draft.updated_at
        );

        edit(&rig, &draft, "Two");
        agree("edit", &fake, &rig, id, &["Two"]).await;
        let second = raw(&fake, 2);
        let line = |raw: &str, name: &str| {
            let line = raw.lines().find(|l| l.starts_with(name)).unwrap();
            line.to_owned()
        };
        assert_eq!(
            line(&first, "X-Opentelex-Draft"),
            line(&second, "X-Opentelex-Draft")
        );
        assert_ne!(line(&first, "Message-ID"), line(&second, "Message-ID"));
        assert_eq!(rig.store.drafts().unwrap()[0].id, draft.id);
        {
            let world = fake.lock();
            assert_eq!(world.count("APPEND"), 2);
            assert_eq!(world.count("BODY.PEEK[]"), 0, "an upload was downloaded");
        }
        rig.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn old_copies_never_take_a_plain_expunge() {
    for caps in [
        without(&["UIDPLUS"]),
        without(&["UIDPLUS", "MOVE", "CONDSTORE"]),
    ] {
        let (fake, _smtp, mut rig, id) = with_drafts(&caps, |w| {
            // Marked by another program that has not expunged yet.
            w.put(DRAFTS, written("marked", "Marked"), &["\\Deleted"]);
        })
        .await;
        let draft = compose(&rig, id, "One");
        agree("upload", &fake, &rig, id, &["One"]).await;
        let draft = edit(&rig, &draft, "Two");
        agree("edit", &fake, &rig, id, &["Two"]).await;
        {
            let world = fake.lock();
            assert!(world.mail(DRAFTS).contains_key(&1), "not ours to remove");
            let expected: &[&str] = if caps.contains("MOVE") { &["One"] } else { &[] };
            assert_eq!(world.texts("Trash"), expected);
        }
        rig.store.delete_draft(draft.id).unwrap();
        agree("deletion", &fake, &rig, id, &[]).await;
        rig.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_connection_neither_loses_nor_doubles_a_draft() {
    for hides in [false, true] {
        for (step, fault) in [
            ("APPEND", Fault::Drop),
            ("APPEND", Fault::DropAfter),
            ("UID STORE", Fault::Drop),
            ("UID STORE", Fault::DropAfter),
            ("UID EXPUNGE", Fault::Drop),
            ("UID EXPUNGE", Fault::DropAfter),
        ] {
            let (fake, _smtp, mut rig, id) =
                with_drafts(FULL, |w| w.hides_append_uid = hides).await;
            let draft = compose(&rig, id, "One");
            agree("upload", &fake, &rig, id, &["One"]).await;
            let before = fake.lock().connections;
            fake.lock().fault(step, fault, 1);
            edit(&rig, &draft, "Two");
            wait("the break", 5, || fake.lock().connections > before).await;
            assert!(!live(&fake).is_empty(), "a copy was there all the time");
            agree(step, &fake, &rig, id, &["Two"]).await;
            assert_eq!(rig.store.drafts().unwrap()[0].id, draft.id);
            rig.stop().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_after_the_upload_leaves_one_copy() {
    // What happens to the draft before the app runs again.
    for then in ["nothing", "edit", "delete"] {
        let (fake, _smtp, mut rig, id) = with_drafts(FULL, |w| w.hides_append_uid = true).await;
        let draft = compose(&rig, id, "One");
        agree("upload", &fake, &rig, id, &["One"]).await;
        fake.lock().fault("APPEND", Fault::DropAfter, 1);
        fake.lock().fault("AUTHENTICATE", Fault::Hang, 1);
        let draft = edit(&rig, &draft, "Two");
        wait("both copies", 5, || live(&fake) == ["One", "Two"]).await;
        rig.stop().await;
        let expected: &[&str] = match then {
            "edit" => {
                edit(&rig, &draft, "Three");
                &["Three"]
            }
            "delete" => {
                rig.store.delete_draft(draft.id).unwrap();
                &[]
            }
            _ => &["Two"],
        };
        fake.lock().faults.clear();
        rig.start();
        agree(then, &fake, &rig, id, expected).await;
        rig.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn drafts_of_other_programs_come_down_and_are_no_mail() {
    let (fake, _smtp, mut rig, id) = with_drafts(FULL, |w| {
        w.put("INBOX", mail("q", "Question"), &["\\Seen"]);
    })
    .await;
    rig.events.lock().unwrap().clear();
    let mut first = written("d1", "From elsewhere");
    let head = b"In-Reply-To: <q@example.org>\r\n";
    first.splice(0..0, head.iter().copied());
    fake.lock().put(DRAFTS, first, &["\\Draft"]);
    agree("download", &fake, &rig, id, &["From elsewhere"]).await;
    let draft = rig.store.drafts().unwrap().remove(0);
    let question = rig.thread(id, "INBOX", "Question");
    assert_eq!(draft.thread_id, Some(question.id));
    assert_eq!(draft.bcc[0].email, "hidden@example.org");
    let events = std::mem::take(&mut *rig.events.lock().unwrap());
    assert!(events.iter().any(|e| matches!(e, Event::MailChanged)));
    // Not unread, not counted, not announced, not found.
    assert_eq!((question.unread, question.message_count), (false, 1));
    let folder = rig.folder(id, DRAFTS).unwrap();
    assert_eq!((folder.unread, folder.total), (0, 0));
    assert!(rig.threads(id, DRAFTS).is_empty() && rig.announced().is_empty());

    // Saved again there: Thunderbird keeps the Message-ID, webmail does not.
    {
        let mut world = fake.lock();
        world.put(DRAFTS, written("d1", "Changed there"), &["\\Draft"]);
        world.boxes.get_mut(DRAFTS).unwrap().mail.remove(&1);
    }
    agree("change", &fake, &rig, id, &["Changed there"]).await;
    assert_eq!(rig.store.drafts().unwrap()[0].id, draft.id);
    {
        let mut world = fake.lock();
        world.put(DRAFTS, written("d2", "Rewritten there"), &["\\Draft"]);
        world.boxes.get_mut(DRAFTS).unwrap().mail.remove(&2);
    }
    agree("rewrite", &fake, &rig, id, &["Rewritten there"]).await;
    assert_eq!(fake.lock().count("APPEND"), 0, "nothing was written here");

    // Edited here, the copy of the other program is replaced.
    let draft = rig.store.drafts().unwrap().remove(0);
    let draft = edit(&rig, &draft, "Finished here");
    agree("edit", &fake, &rig, id, &["Finished here"]).await;
    let key = opentelex_mime::parse_draft(&fake.lock().mail(DRAFTS)[&4].raw)
        .key
        .unwrap();
    // Another installation goes on with it.
    {
        let mut world = fake.lock();
        world.put(DRAFTS, keyed(&key, "x", "Finished there"), &["\\Draft"]);
        world.boxes.get_mut(DRAFTS).unwrap().mail.remove(&4);
    }
    agree("the other one", &fake, &rig, id, &["Finished there"]).await;
    assert_eq!(rig.store.drafts().unwrap()[0].id, draft.id);

    // Marked as deleted there is enough.
    rig.events.lock().unwrap().clear();
    fake.lock().flag(DRAFTS, 5, "\\Deleted", true);
    agree("deletion", &fake, &rig, id, &[]).await;
    let events = std::mem::take(&mut *rig.events.lock().unwrap());
    assert!(events.iter().any(|e| matches!(e, Event::MailChanged)));
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_on_both_sides_keep_both() {
    let (fake, _smtp, mut rig, id) = with_drafts(FULL, |_| {}).await;
    let draft = compose(&rig, id, "One");
    agree("upload", &fake, &rig, id, &["One"]).await;
    let key = opentelex_mime::parse_draft(raw(&fake, 1).as_bytes())
        .key
        .unwrap();
    rig.stop().await;
    edit(&rig, &draft, "Mine");
    {
        let mut world = fake.lock();
        world.put(DRAFTS, keyed(&key, "x", "Theirs"), &["\\Draft"]);
        world.boxes.get_mut(DRAFTS).unwrap().mail.remove(&1);
    }
    rig.start();
    agree("conflict", &fake, &rig, id, &["Mine", "Theirs"]).await;
    assert_eq!(rig.store.draft(draft.id).unwrap().body, "Theirs");
    let keys: std::collections::HashSet<_> = fake
        .lock()
        .mail(DRAFTS)
        .values()
        .map(|m| opentelex_mime::parse_draft(&m.raw).key)
        .collect();
    assert_eq!(keys.len(), 2, "each has a key of its own");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_version_written_at_the_same_moment_is_not_lost() {
    let (fake, _smtp, mut rig, id) = with_drafts(FULL, |_| {}).await;
    let draft = compose(&rig, id, "One");
    agree("upload", &fake, &rig, id, &["One"]).await;
    let key = opentelex_mime::parse_draft(raw(&fake, 1).as_bytes())
        .key
        .unwrap();
    // Arrives after the last look and right before the upload.
    fake.lock().fault("APPEND", Fault::Hang, 1);
    edit(&rig, &draft, "Mine");
    wait("the upload", 5, || fake.lock().count("APPEND") == 2).await;
    fake.lock()
        .put(DRAFTS, keyed(&key, "x", "Theirs"), &["\\Draft"]);
    // The upload never got through, so it is tried again after a restart.
    rig.stop().await;
    rig.start();
    agree("race", &fake, &rig, id, &["Mine", "Theirs"]).await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn deleted_offline_and_changed_offline() {
    let (fake, _smtp, mut rig, id) = with_drafts(FULL, |w| {
        w.put(DRAFTS, written("d1", "Delete here"), &["\\Draft"]);
        w.put(DRAFTS, written("d2", "Delete there"), &["\\Draft"]);
        w.put(
            DRAFTS,
            written("d3", "Delete there, change here"),
            &["\\Draft"],
        );
        w.put(DRAFTS, written("d4", "Leave"), &["\\Draft"]);
    })
    .await;
    rig.stop().await;
    let find = |text: &str| {
        let all = rig.store.drafts().unwrap();
        all.into_iter().find(|d| d.body == text).unwrap()
    };
    rig.store.delete_draft(find("Delete here").id).unwrap();
    edit(&rig, &find("Delete there, change here"), "Changed here");
    fake.lock()
        .boxes
        .get_mut(DRAFTS)
        .unwrap()
        .mail
        .retain(|uid, _| ![2, 3].contains(uid));
    rig.start();
    agree("changes", &fake, &rig, id, &["Changed here", "Leave"]).await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sending_takes_the_copy_away_and_nothing_goes_up_before() {
    let (fake, smtp, mut rig, id) = with_drafts(FULL, |_| {}).await;
    let draft = compose(&rig, id, "One");
    agree("upload", &fake, &rig, id, &["One"]).await;
    let key = opentelex_mime::parse_draft(raw(&fake, 1).as_bytes())
        .key
        .unwrap();
    // Changed and approved right away: this version never goes up.
    let draft = edit(&rig, &draft, "Approved");
    let item = rig.store.queue_send(draft.id, unix_now() + 1000).unwrap();
    // A change made elsewhere does not touch what was approved.
    fake.lock()
        .put(DRAFTS, keyed(&key, "x", "Sneaked in"), &["\\Draft"]);
    rig.engine().sync_now(None);
    pause(1500).await;
    assert_eq!(fake.lock().count("APPEND"), 1);
    assert_eq!(rig.store.outbox().unwrap()[0].draft.body, "Approved");
    assert!(texts(&rig).is_empty());
    {
        let mut world = fake.lock();
        world.boxes.get_mut(DRAFTS).unwrap().mail.remove(&2);
    }

    // Refused by the mail server: it is still a draft, there as well.
    rig.store.cancel_send(item.id).unwrap();
    agree("taken back", &fake, &rig, id, &["Approved"]).await;
    smtp.replies.lock().unwrap().push("550 no");
    rig.store.queue_send(draft.id, unix_now()).unwrap();
    wait("refusal", 5, || {
        rig.store
            .outbox()
            .unwrap()
            .iter()
            .any(|i| i.last_error.is_some())
    })
    .await;
    assert_eq!(live(&fake), ["Approved"]);

    let item = rig.store.outbox().unwrap().remove(0);
    rig.store.cancel_send(item.id).unwrap();
    rig.store.queue_send(draft.id, unix_now()).unwrap();
    wait("sending", 5, || smtp.mail.lock().unwrap().len() == 1).await;
    agree("sent", &fake, &rig, id, &[]).await;
    wait("copy", 5, || fake.lock().mail("Sent").len() == 1).await;
    let sent = String::from_utf8(smtp.mail.lock().unwrap()[0].clone()).unwrap();
    let filed = String::from_utf8(fake.lock().mail("Sent")[&1].raw.clone()).unwrap();
    for raw in [sent, filed] {
        let raw = raw.to_lowercase();
        assert!(raw.contains("approved"));
        for secret in ["opentelex-draft", &key, "\nbcc:", "secret@"] {
            assert!(!raw.contains(secret), "{secret} in {raw}");
        }
    }
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rebuilt_drafts_folder_changes_nothing() {
    let (fake, _smtp, mut rig, id) = with_drafts(FULL, |w| {
        w.put(DRAFTS, written("d1", "Theirs"), &["\\Draft"]);
        w.put(DRAFTS, written("d2", "Lost by the server"), &["\\Draft"]);
        let nameless = b"To: a@example.org\r\nSubject: x\r\n\r\nNo id\r\n";
        w.put(DRAFTS, nameless.to_vec(), &["\\Draft"]);
    })
    .await;
    compose(&rig, id, "Own");
    let all = ["Lost by the server", "No id", "Own", "Theirs"];
    agree("before", &fake, &rig, id, &all).await;
    let ids = |rig: &Rig| {
        let mut ids: Vec<_> = rig.store.drafts().unwrap().iter().map(|d| d.id).collect();
        ids.sort_unstable();
        ids
    };
    let before = ids(&rig);
    {
        let mut world = fake.lock();
        let folder = world.boxes.get_mut(DRAFTS).unwrap();
        folder.validity += 1;
        folder.next = 1;
        let mut old = std::mem::take(&mut folder.mail);
        old.remove(&2);
        // In another order, so that the old UIDs name other drafts now.
        for (_, m) in old.into_iter().rev() {
            world.put(DRAFTS, m.raw, &["\\Draft"]);
        }
    }
    rig.engine().sync_now(None);
    wait("the rebuilt folder", 5, || {
        rig.store
            .folder_state(rig.folder(id, DRAFTS).unwrap().id)
            .unwrap()
            .uid_validity
            == 1001
    })
    .await;
    agree("after", &fake, &rig, id, &all).await;
    assert_eq!(ids(&rig), before);
    // The right copy is replaced and removed afterwards.
    let own = rig
        .store
        .drafts()
        .unwrap()
        .into_iter()
        .find(|d| d.body == "Own")
        .unwrap();
    edit(&rig, &own, "Own, edited");
    let all = ["Lost by the server", "No id", "Own, edited", "Theirs"];
    agree("edit", &fake, &rig, id, &all).await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_short_reply_deletes_no_drafts() {
    let (fake, _smtp, mut rig, id) = with_drafts(FULL, |w| {
        w.put(DRAFTS, written("d1", "One"), &["\\Draft"]);
    })
    .await;
    agree("before", &fake, &rig, id, &["One"]).await;
    let folder = rig.folder(id, DRAFTS).unwrap().id;
    fake.lock()
        .fault("UID SEARCH ALL", Fault::Say("OK nothing"), 50);
    // Enough of a change to look again.
    fake.lock().flag(DRAFTS, 1, "\\Flagged", true);
    pause(1200).await;
    assert_eq!(texts(&rig), ["One"]);
    assert_eq!(rig.store.draft_uids(folder).unwrap(), [1]);
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_folder_is_created_when_there_is_none() {
    let (fake, _smtp, mut rig, id) = synced(FULL, |_| {}).await;
    assert_eq!(
        fake.lock().count("CREATE"),
        0,
        "not before there is a draft"
    );
    compose(&rig, id, "One");
    wait("the folder", 5, || fake.lock().boxes.contains_key(DRAFTS)).await;
    agree("upload", &fake, &rig, id, &["One"]).await;
    rig.stop().await;

    // Refused: the draft stays here and everything else goes on.
    let (fake, _smtp, mut rig, id) = synced(FULL, |w| {
        w.fault("CREATE", Fault::Say("NO [CANNOT] no"), 99);
    })
    .await;
    compose(&rig, id, "One");
    wait("the request", 5, || fake.lock().count("CREATE") > 0).await;
    fake.lock().put("INBOX", mail("new", "Fresh"), &[]);
    wait("mail", 5, || !rig.announced().is_empty()).await;
    pause(1500).await;
    assert_eq!(fake.lock().count("CREATE"), 2, "asked again and again");
    assert_eq!(texts(&rig), ["One"]);
    assert_eq!(rig.status(id), ("idle".into(), None));
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_upload_waits_and_disturbs_nothing() {
    let (fake, _smtp, mut rig, id) = with_drafts(FULL, |w| {
        w.fault("APPEND", Fault::Say("NO [OVERQUOTA] full"), 1);
    })
    .await;
    compose(&rig, id, "One");
    wait("the refusal", 5, || fake.lock().count("APPEND") == 1).await;
    fake.lock().put("INBOX", mail("new", "Fresh"), &[]);
    wait("mail", 5, || !rig.announced().is_empty()).await;
    assert_eq!(rig.status(id).0, "idle");
    assert_eq!(texts(&rig), ["One"]);
    agree("second try", &fake, &rig, id, &["One"]).await;
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn formatting_survives_until_the_text_is_edited() {
    let (fake, smtp, mut rig, id) = with_drafts(FULL, |w| {
        w.put(DRAFTS, FORMATTED.as_bytes().to_vec(), &["\\Draft"]);
    })
    .await;
    agree("download", &fake, &rig, id, &["Some bold words"]).await;
    let draft = rig.store.drafts().unwrap().remove(0);
    assert!(draft.formatted);
    // Opened and closed.
    let draft = close(&rig, &draft);
    pause(500).await;
    assert_eq!(fake.lock().count("APPEND"), 0);
    // Only the subject.
    let subject = "New plan".into();
    let draft = close(&rig, &Draft { subject, ..draft });
    assert!(draft.formatted);
    agree("header", &fake, &rig, id, &["Some bold words"]).await;
    let up = raw(&fake, 2);
    assert!(
        up.contains("Subject: New plan\r\n") && up.contains("Some <b>bold</b> words"),
        "{up}"
    );
    // Sent without an edit it looks as it was written.
    rig.store.queue_send(draft.id, unix_now()).unwrap();
    wait("sending", 5, || smtp.mail.lock().unwrap().len() == 1).await;
    let sent = String::from_utf8(smtp.mail.lock().unwrap()[0].clone()).unwrap();
    assert!(
        sent.contains("<b>bold</b>") && !sent.contains("Opentelex"),
        "{sent}"
    );
    agree("sent", &fake, &rig, id, &[]).await;

    fake.lock()
        .put(DRAFTS, FORMATTED.as_bytes().to_vec(), &["\\Draft"]);
    wait("another", 5, || texts(&rig).len() == 1).await;
    let draft = rig.store.drafts().unwrap().remove(0);
    assert!(!edit(&rig, &draft, "Plain words").formatted);
    agree("edit", &fake, &rig, id, &["Plain words"]).await;
    assert!(!raw(&fake, 4).contains("<b>"));
    rig.stop().await;
}

/// Follows what Google documents; a real account was not at hand.
#[tokio::test(flavor = "multi_thread")]
async fn on_gmail_old_drafts_do_not_pile_up_in_all_mail() {
    let caps = format!("{FULL} X-GM-EXT-1");
    for (caps, hides) in [(caps.clone(), false), (caps, true)] {
        let (fake, _smtp, mut rig, id) = synced(&caps, |w| {
            w.boxes.retain(|name, _| name == "INBOX");
            w.add_box("[Gmail]/All Mail", "\\All");
            w.add_box("[Gmail]/Drafts", "\\Drafts");
            w.add_box("[Gmail]/Trash", "\\Trash");
            w.put("[Gmail]/Trash", mail("t", "Trashed before"), &["\\Seen"]);
            w.hides_append_uid = hides;
        })
        .await;
        let there = |fake: &Fake| fake.lock().texts("[Gmail]/Drafts");
        let mut draft = compose(&rig, id, "One");
        for text in ["Two", "Three", "Four"] {
            wait("upload", 5, || there(&fake) == [draft.body.clone()]).await;
            draft = edit(&rig, &draft, text);
        }
        wait("upload", 5, || there(&fake) == ["Four"]).await;
        assert_eq!(fake.lock().texts("[Gmail]/All Mail"), ["Four"]);
        wait("the trash", 5, || {
            fake.lock().texts("[Gmail]/Trash") == ["Body of Trashed before"]
        })
        .await;
        rig.engine().sync_now(None);
        pause(800).await;
        // All Mail holds it too, but it is not shown as mail.
        assert!(rig.threads(id, "[Gmail]/All Mail").is_empty());
        rig.store.delete_draft(draft.id).unwrap();
        wait("deletion", 5, || there(&fake).is_empty()).await;
        assert!(fake.lock().texts("[Gmail]/All Mail").is_empty());
        rig.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn too_large_drafts_stay_on_the_server() {
    let attachment = |size: usize| {
        let line = "A".repeat(76) + "\r\n";
        let mut raw = b"Subject: Big\r\nMessage-ID: <big@example.org>\r\nContent-Type: application/pdf; name=big.pdf\r\n\
            Content-Disposition: attachment\r\nContent-Transfer-Encoding: base64\r\n\r\n"
            .to_vec();
        raw.extend(line.repeat(size / 57).into_bytes());
        raw
    };
    let (fake, _smtp, mut rig, id) = with_drafts(FULL, |w| {
        w.put(DRAFTS, attachment(26 * 1024 * 1024), &["\\Draft"]);
        w.put(DRAFTS, attachment(24 * 1024 * 1024), &["\\Draft"]);
        let liar = w.put(DRAFTS, written("d3", "Huge"), &["\\Draft"]);
        let folder = w.boxes.get_mut(DRAFTS).unwrap();
        folder.mail.get_mut(&liar).unwrap().size = Some(100 << 20);
    })
    .await;
    // The one that fits is larger than what is downloaded in one go.
    let drafts = rig.store.drafts().unwrap();
    assert_eq!(drafts.len(), 1);
    let size = std::fs::metadata(&drafts[0].attachments[0]).unwrap().len();
    assert_eq!(size, (24 * 1024 * 1024 / 57 * 57) as u64);
    assert!(fake.lock().count("<0.8388608>") > 0);
    let downloads = fake.lock().count("BODY.PEEK[]");
    rig.engine().sync_now(None);
    pause(800).await;
    assert_eq!(fake.lock().count("BODY.PEEK[]"), downloads, "tried again");
    assert_eq!(fake.lock().mail(DRAFTS).len(), 3);
    assert_eq!(rig.status(id).0, "idle");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn quiet_while_nothing_happens() {
    let (fake, _smtp, mut rig, id) = with_drafts(FULL, |w| {
        w.put(DRAFTS, written("d1", "One"), &["\\Draft"]);
    })
    .await;
    compose(&rig, id, "Two");
    agree("upload", &fake, &rig, id, &["One", "Two"]).await;
    fake.lock().log.clear();
    pause(1500).await;
    let mut work = std::mem::take(&mut fake.lock().log);
    work.retain(|l| !l.starts_with("SELECT") && l != "IDLE");
    assert!(work.is_empty(), "{work:?}");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_draft_goes_up_without_waiting_for_the_next_poll() {
    let (fake, _smtp, mut rig, id) = with_drafts(FULL, |_| {}).await;
    rig.stop().await;
    rig.timing.others = std::time::Duration::from_secs(600);
    rig.start();
    wait("sync", 5, || rig.status(id).0 == "idle").await;
    pause(500).await;
    fake.lock().log.clear();
    let draft = compose(&rig, id, "One");
    wait("upload", 4, || live(&fake) == ["One"]).await;
    edit(&rig, &draft, "Two");
    wait("the old copy", 6, || live(&fake) == ["Two"]).await;
    rig.store.delete_draft(draft.id).unwrap();
    wait("deletion", 4, || live(&fake).is_empty()).await;
    pause(1500).await;
    let selects = fake.lock().count("SELECT");
    assert!(selects < 25, "it went round in circles: {selects}");
    rig.stop().await;
}
