//! The store, sign-in and sync engine together against a real server.
//! Run with `scripts/e2e.sh`.
//!
//! Every test uses addresses of its own, so they can share one server and run
//! at the same time.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use opentelex_auth::Auth;
use opentelex_core::models::*;
use opentelex_core::store::Store;
use opentelex_core::{Error, MailAccess, Result, Secrets};
use opentelex_e2e::imap::Mailbox;
use opentelex_e2e::seed::{self, ANN, HOSTILE_SUBJECT, MEI};
use opentelex_e2e::{PASSWORD, Server};
use opentelex_sync::{Engine, Event};
use tempfile::TempDir;

static SERVER: LazyLock<Server> = LazyLock::new(|| Server::start("test", 51_000));

/// How long the engine gets to notice or do something.
const PATIENCE: Duration = Duration::from_secs(30);

#[derive(Default)]
struct MemorySecrets(Mutex<HashMap<String, String>>);

impl Secrets for MemorySecrets {
    fn get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    fn set(&self, key: &str, value: &str) -> Result<()> {
        self.0.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<()> {
        self.0.lock().unwrap().remove(key);
        Ok(())
    }
}

/// The app without its window.
struct App {
    store: Arc<Store>,
    auth: Auth,
    engine: Engine,
    events: Arc<Mutex<Vec<Event>>>,
}

impl App {
    fn open(dir: &Path, secrets: &Arc<MemorySecrets>) -> App {
        let store = Arc::new(Store::open(&dir.join("opentelex.db")).unwrap());
        let auth = Auth::new(store.clone(), secrets.clone());
        let events = Arc::new(Mutex::new(Vec::new()));
        let log = events.clone();
        let engine = Engine::start(
            store.clone(),
            auth.clone(),
            Arc::new(move |event| log.lock().unwrap().push(event)),
        );
        App {
            store,
            auth,
            engine,
            events,
        }
    }

    /// Adds an account and waits for its first sync.
    async fn add(&self, server: &Server, email: &str) -> i64 {
        let id = self.add_with_password(server, email, PASSWORD);
        eventually("the first sync", || {
            self.store.account(id).unwrap().last_sync
        })
        .await;
        id
    }

    fn add_with_password(&self, server: &Server, email: &str, password: &str) -> i64 {
        let name = email.split('@').next().unwrap();
        let account = self
            .store
            .add_account(email, name, AuthKind::Password, &server.settings(email))
            .unwrap();
        self.auth.save_password(account.id, password).unwrap();
        self.engine.add_account(account.id);
        account.id
    }

    fn list(&self, view: View, account_id: Option<i64>) -> Vec<ThreadSummary> {
        self.store
            .threads(&ThreadQuery {
                view,
                account_id,
                limit: 200,
                ..Default::default()
            })
            .unwrap()
            .items
    }

    fn find(&self, view: View, account_id: i64, subject: &str) -> Option<ThreadSummary> {
        self.list(view, Some(account_id))
            .into_iter()
            .find(|t| t.subject.contains(subject))
    }

    async fn wait_for(&self, view: View, account_id: i64, subject: &str) -> ThreadSummary {
        eventually(&format!("{subject:?} in {view:?}"), || {
            self.find(view, account_id, subject)
        })
        .await
    }

    fn act(&self, thread: i64, action: ThreadAction) {
        self.store.apply(&[thread], &action).unwrap();
        self.engine.wake();
    }

    fn queue(&self, draft: Draft, send_at: i64) -> OutboxItem {
        let draft = self.store.save_draft(&draft).unwrap();
        let item = self.store.queue_send(draft.id, send_at).unwrap();
        self.engine.wake();
        item
    }

    fn new_mail(&self, account: i64) -> usize {
        let events = self.events.lock().unwrap();
        events
            .iter()
            .filter_map(|e| match e {
                Event::NewMail {
                    account_id,
                    message_ids,
                } if *account_id == account => Some(message_ids.len()),
                _ => None,
            })
            .sum()
    }
}

async fn eventually<T>(what: &str, check: impl FnMut() -> Option<T>) -> T {
    match within(PATIENCE, check).await {
        Some(value) => value,
        None => panic!("waited {PATIENCE:?} for {what}"),
    }
}

async fn within<T>(limit: Duration, mut check: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(value) = check() {
            return Some(value);
        }
        if Instant::now() > deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn now() -> i64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    now.as_secs() as i64
}

fn draft(account_id: i64, to: &str, subject: &str) -> Draft {
    Draft {
        account_id,
        to: vec![Address {
            name: String::new(),
            email: to.into(),
        }],
        subject: subject.into(),
        body: format!("About {subject}.\n\n.\nA line after a lonely dot."),
        ..Default::default()
    }
}

/// Puts a plain message into the inbox; its Message-ID is `<id>@test`.
fn deliver(mailbox: &mut Mailbox, id: &str, subject: &str, age: i64) {
    let raw = format!(
        "Message-ID: <{id}@test>\r\nFrom: Carol <carol@example.com>\r\nTo: me@opentelex.test\r\n\
         Subject: {subject}\r\nDate: {}\r\n\r\nThis is {subject}.\r\n",
        mail_builder::headers::date::Date::new(now() - age).to_rfc822()
    );
    mailbox
        .append("INBOX", "", now() - age, raw.as_bytes())
        .unwrap();
}

/// Waits until the message is in `folder` once and nowhere else.
async fn only_in(mailbox: &mut Mailbox, id: &str, folder: &str) -> u32 {
    let id = format!("{id}@test");
    let mut places = Vec::new();
    let found = within(PATIENCE, || {
        places.clear();
        for name in ["INBOX", "Archive", "Trash", "Junk", "Sent", "Drafts"] {
            for uid in mailbox.find(name, &id).unwrap() {
                places.push((name, uid));
            }
        }
        matches!(places[..], [(name, _)] if name == folder).then(|| places[0].1)
    })
    .await;
    found.unwrap_or_else(|| panic!("{id} should be only in {folder}, but is in {places:?}"))
}

fn temp() -> (TempDir, Arc<MemorySecrets>) {
    (tempfile::tempdir().unwrap(), Arc::default())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker"]
async fn two_accounts_share_the_unified_inbox() {
    let (dir, secrets) = temp();
    let mut first = SERVER.mailbox("unified-a@opentelex.test");
    let mut second = SERVER.mailbox("unified-b@opentelex.test");
    deliver(&mut first, "u1", "Apples", 300);
    deliver(&mut second, "u2", "Bananas", 200);
    deliver(&mut first, "u3", "Cherries", 100);

    let app = App::open(dir.path(), &secrets);
    let a = app.add(&SERVER, "unified-a@opentelex.test").await;
    let b = app.add(&SERVER, "unified-b@opentelex.test").await;
    app.wait_for(View::Inbox, a, "Apples").await;
    app.wait_for(View::Inbox, b, "Bananas").await;

    let subjects = |account| -> Vec<String> {
        let threads = app.list(View::Inbox, account).into_iter();
        threads.map(|t| t.subject).collect()
    };
    assert_eq!(subjects(None), ["Cherries", "Bananas", "Apples"]);
    assert_eq!(subjects(Some(a)), ["Cherries", "Apples"]);
    assert_eq!(subjects(Some(b)), ["Bananas"]);

    let folders = app.store.folders().unwrap();
    for role in [
        FolderRole::Inbox,
        FolderRole::Sent,
        FolderRole::Drafts,
        FolderRole::Archive,
        FolderRole::Spam,
        FolderRole::Trash,
    ] {
        let count = folders.iter().filter(|f| f.role == role).count();
        assert_eq!(count, 2, "{role:?}");
    }
    let inbox = folders
        .iter()
        .find(|f| f.account_id == a && f.role == FolderRole::Inbox);
    assert_eq!(inbox.map(|f| (f.unread, f.total)), Some((2, 2)));
    // Stopping hands out the events still waiting. Mail that was already there
    // is not news.
    app.engine.stop().await;
    assert_eq!(app.new_mail(a) + app.new_mail(b), 0);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker"]
async fn a_conversation_between_two_accounts_is_one_thread() {
    let (dir, secrets) = temp();
    let app = App::open(dir.path(), &secrets);
    let a = app.add(&SERVER, "talk-a@opentelex.test").await;
    let b = app.add(&SERVER, "talk-b@opentelex.test").await;

    app.queue(draft(a, "talk-b@opentelex.test", "Garden plans"), now());
    let received = app.wait_for(View::Inbox, b, "Garden plans").await;
    assert!(received.unread);
    eventually("a new mail event", || (app.new_mail(b) == 1).then_some(())).await;
    let question = app.store.thread(received.id).unwrap().messages.remove(0);
    assert_eq!(question.from.email, "talk-a@opentelex.test");
    assert!(
        question.text.contains("\n.\nA line after"),
        "{:?}",
        question.text
    );
    assert!(!question.outgoing);

    let mut answer = draft(b, "talk-a@opentelex.test", "Re: Garden plans");
    answer.in_reply_to = Some(question.id);
    app.queue(answer, now());

    for (account, outgoing) in [(a, [true, false]), (b, [false, true])] {
        let messages = eventually("both messages in one thread", || {
            let thread = app.find(View::Inbox, account, "Garden plans")?;
            let messages = app.store.thread(thread.id).unwrap().messages;
            (messages.len() >= 2).then_some(messages)
        })
        .await;
        let seen: Vec<bool> = messages.iter().map(|m| m.outgoing).collect();
        assert_eq!(seen, outgoing);
        assert_eq!(messages[0].message_id, question.message_id);
        assert_eq!(app.list(View::All, Some(account)).len(), 1);
    }
    eventually("an empty outbox", || {
        app.store.outbox().unwrap().is_empty().then_some(())
    })
    .await;

    // Exactly one copy on each side.
    let mut mailbox = SERVER.mailbox("talk-a@opentelex.test");
    let sent = mailbox.find("Sent", &question.message_id).unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(mailbox.flags("Sent", sent[0]).unwrap(), ["\\Seen"]);
    let mut mailbox = SERVER.mailbox("talk-b@opentelex.test");
    assert_eq!(
        mailbox.find("INBOX", &question.message_id).unwrap().len(),
        1
    );
    app.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker"]
async fn changes_reach_the_server() {
    let (dir, secrets) = temp();
    let email = "outgoing-changes@opentelex.test";
    let mut mailbox = SERVER.mailbox(email);
    for (i, name) in ["Archived", "Starred", "Opened", "Trashed", "Junked"]
        .iter()
        .enumerate()
    {
        deliver(&mut mailbox, name, name, 100 + i as i64);
    }
    let app = App::open(dir.path(), &secrets);
    let id = app.add(&SERVER, email).await;
    for (name, action) in [
        ("Archived", ThreadAction::Archive),
        ("Starred", ThreadAction::Star),
        ("Opened", ThreadAction::Read),
        ("Trashed", ThreadAction::Trash),
        ("Junked", ThreadAction::Spam),
    ] {
        let thread = app.wait_for(View::Inbox, id, name).await;
        app.act(thread.id, action);
    }

    only_in(&mut mailbox, "Archived", "Archive").await;
    only_in(&mut mailbox, "Trashed", "Trash").await;
    only_in(&mut mailbox, "Junked", "Junk").await;
    for (name, flag) in [("Starred", "\\Flagged"), ("Opened", "\\Seen")] {
        let uid = only_in(&mut mailbox, name, "INBOX").await;
        eventually(&format!("{flag} on {name}"), || {
            (mailbox.flags("INBOX", uid).unwrap() == [flag]).then_some(())
        })
        .await;
    }

    // And back again.
    let undo = [
        (View::Archive, "Archived", ThreadAction::Inbox),
        (View::Starred, "Starred", ThreadAction::Unstar),
        (View::Inbox, "Opened", ThreadAction::Unread),
    ];
    for (view, name, action) in undo {
        let thread = app.wait_for(view, id, name).await;
        app.act(thread.id, action);
    }
    for name in ["Archived", "Starred", "Opened"] {
        let uid = only_in(&mut mailbox, name, "INBOX").await;
        eventually(&format!("no flags on {name}"), || {
            mailbox
                .flags("INBOX", uid)
                .unwrap()
                .is_empty()
                .then_some(())
        })
        .await;
    }
    app.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker"]
async fn changes_by_another_client_arrive() {
    let (dir, secrets) = temp();
    let email = "incoming-changes@opentelex.test";
    let mut other = SERVER.mailbox(email);
    for (i, name) in ["Flagged", "Moved", "Deleted"].iter().enumerate() {
        deliver(&mut other, name, name, 100 + i as i64);
    }
    let app = App::open(dir.path(), &secrets);
    let id = app.add(&SERVER, email).await;
    app.wait_for(View::Inbox, id, "Deleted").await;

    // No sync_now: IDLE has to bring this.
    deliver(&mut other, "Pushed", "Pushed", 0);
    let started = Instant::now();
    app.wait_for(View::Inbox, id, "Pushed").await;
    println!("new mail took {:?}", started.elapsed());
    eventually("a new mail event", || (app.new_mail(id) == 1).then_some(())).await;

    let mut uid = |name: &str| other.find("INBOX", &format!("{name}@test")).unwrap()[0];
    let (flagged, moved, deleted) = (uid("Flagged"), uid("Moved"), uid("Deleted"));
    other
        .store("INBOX", flagged, "+FLAGS (\\Seen \\Flagged)")
        .unwrap();
    other.move_to("INBOX", moved, "Archive").unwrap();
    other.delete("INBOX", deleted).unwrap();

    eventually("the flags", || {
        let thread = app.find(View::Inbox, id, "Flagged")?;
        (thread.starred && !thread.unread).then_some(())
    })
    .await;
    eventually("the deletion", || {
        app.find(View::All, id, "Deleted").is_none().then_some(())
    })
    .await;
    eventually("the move", || {
        app.find(View::Inbox, id, "Moved").is_none().then_some(())
    })
    .await;
    // Only the inbox is watched; the other folders come with the next sync.
    app.engine.sync_now(Some(id));
    app.wait_for(View::Archive, id, "Moved").await;
    app.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker"]
async fn restarting_does_not_duplicate_anything() {
    let (dir, secrets) = temp();
    let email = "restart@opentelex.test";
    let mut mailbox = SERVER.mailbox(email);
    deliver(&mut mailbox, "Kept", "Kept", 200);
    deliver(&mut mailbox, "Filed", "Filed", 100);

    let app = App::open(dir.path(), &secrets);
    let id = app.add(&SERVER, email).await;
    let kept = app.wait_for(View::Inbox, id, "Kept").await;
    let filed = app.wait_for(View::Inbox, id, "Filed").await;
    app.engine.stop().await;
    // Queued but not sent, as when the app is closed right after a click.
    app.store
        .apply(&[filed.id], &ThreadAction::Archive)
        .unwrap();
    drop(app);
    deliver(&mut mailbox, "Meanwhile", "Meanwhile", 0);

    let mut last_sync = 0;
    for round in 0..3 {
        let app = App::open(dir.path(), &secrets);
        app.wait_for(View::Inbox, id, "Meanwhile").await;
        only_in(&mut mailbox, "Filed", "Archive").await;
        // Let a whole sync pass, so that a duplicate would have shown up.
        app.engine.sync_now(None);
        last_sync = eventually("another sync", || {
            let at = app.store.account(id).unwrap().last_sync?;
            (at > last_sync && app.store.pending_ops(id, i64::MAX).unwrap().is_empty())
                .then_some(at)
        })
        .await;

        let all = app.list(View::All, Some(id));
        assert_eq!(all.len(), 3, "round {round}: {all:?}");
        for thread in &all {
            assert_eq!(thread.message_count, 1, "round {round}: {thread:?}");
        }
        assert!(all.iter().any(|t| t.id == kept.id));
        let archive = app.list(View::Archive, Some(id));
        assert_eq!(archive.len(), 1, "round {round}: {archive:?}");
        app.engine.stop().await;
        tokio::time::sleep(Duration::from_millis(1100)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker"]
async fn works_offline_and_catches_up() {
    // Its own server, because this one goes away.
    let server = Server::start("offline", 52_000);
    let (dir, secrets) = temp();
    let (email, friend) = ("offline@opentelex.test", "friend@opentelex.test");
    let mut mailbox = server.mailbox(email);
    deliver(&mut mailbox, "Filed", "Filed", 200);
    deliver(&mut mailbox, "Starred", "Starred", 100);
    drop(mailbox);
    let app = App::open(dir.path(), &secrets);
    let id = app.add(&server, email).await;
    let filed = app.wait_for(View::Inbox, id, "Filed").await;
    let starred = app.wait_for(View::Inbox, id, "Starred").await;

    server.stop();
    app.act(filed.id, ThreadAction::Archive);
    app.act(starred.id, ThreadAction::Star);
    app.queue(draft(id, friend, "Written on the train"), now());
    app.engine.sync_now(None);

    // Everything shows locally at once and stays that way.
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(app.find(View::Archive, id, "Filed").is_some());
    assert!(app.find(View::Inbox, id, "Filed").is_none());
    assert!(app.find(View::Starred, id, "Starred").is_some());
    let detail = app.store.thread(starred.id).unwrap();
    assert!(detail.messages[0].text.contains("This is Starred"));
    let outbox = app.store.outbox().unwrap();
    assert_eq!(outbox.len(), 1);
    let account = app.store.account(id).unwrap();
    println!(
        "offline: status {}, {:?}, outbox {:?}",
        account.status, account.last_error, outbox[0].last_error
    );
    assert_ne!(account.status, "auth");

    let back = Instant::now();
    server.start_again();
    // What the app does when the user presses refresh.
    app.engine.sync_now(None);
    let mut mailbox = server.mailbox(email);
    only_in(&mut mailbox, "Filed", "Archive").await;
    let uid = only_in(&mut mailbox, "Starred", "INBOX").await;
    eventually("the star on the server", || {
        let flags = mailbox.flags("INBOX", uid).unwrap();
        flags.contains(&"\\Flagged".to_string()).then_some(())
    })
    .await;
    let mut inbox = server.mailbox(friend);
    // The outbox backs off, so this may take longer than the rest.
    within(Duration::from_secs(150), || {
        (!inbox.uids("INBOX").unwrap().is_empty()).then_some(())
    })
    .await
    .expect("the queued mail should go out");
    println!("caught up after {:?}", back.elapsed());
    eventually("an idle account with an empty outbox", || {
        let idle = app.store.account(id).unwrap().status == "idle";
        (idle && app.store.outbox().unwrap().is_empty()).then_some(())
    })
    .await;
    assert_eq!(inbox.uids("INBOX").unwrap().len(), 1);
    app.engine.stop().await;
    server.remove();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker"]
async fn sending_can_be_undone() {
    let (dir, secrets) = temp();
    let app = App::open(dir.path(), &secrets);
    let id = app.add(&SERVER, "undo@opentelex.test").await;
    let to = "undo-friend@opentelex.test";
    let mut inbox = SERVER.mailbox(to);

    let item = app.queue(draft(id, to, "Too hasty"), now() + 4);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let restored = app.store.cancel_send(item.id).unwrap();
    app.engine.wake();
    assert_eq!(restored.subject, "Too hasty");
    assert!(app.store.outbox().unwrap().is_empty());
    let drafts = app.store.drafts().unwrap();
    assert!(drafts.iter().any(|d| d.id == restored.id));

    tokio::time::sleep(Duration::from_secs(6)).await;
    assert!(inbox.uids("INBOX").unwrap().is_empty());

    // The same draft can still be sent, and only once it is due.
    let item = app.store.queue_send(restored.id, now() + 4).unwrap();
    app.engine.wake();
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(inbox.uids("INBOX").unwrap().is_empty());
    eventually("the mail", || {
        (inbox.uids("INBOX").unwrap().len() == 1).then_some(())
    })
    .await;
    eventually("an empty outbox", || {
        app.store.outbox().unwrap().is_empty().then_some(())
    })
    .await;
    assert!(app.store.cancel_send(item.id).is_err());
    app.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker"]
async fn attachments_survive_byte_for_byte() {
    let (dir, secrets) = temp();
    let app = App::open(dir.path(), &secrets);
    let a = app.add(&SERVER, "files-a@opentelex.test").await;
    let b = app.add(&SERVER, "files-b@opentelex.test").await;

    let every_byte: Vec<u8> = (0..=255u8).cycle().take(300_001).collect();
    let files: [(&str, Vec<u8>); 5] = [
        ("every byte.bin", every_byte),
        ("empty.dat", Vec::new()),
        // Text is where line endings and dots tend to get rewritten.
        (
            "notes.txt",
            b"unix\nmac\rdos\r\n.\n..\r\n.\r\nno end".to_vec(),
        ),
        (
            "Pr\u{e4}sentation \u{2013} \u{4f1a}\u{8b70}.csv",
            "a;b\n\u{e9};\u{4f1a}\n".as_bytes().to_vec(),
        ),
        (
            "forwarded.eml",
            b"Subject: inner\r\nMIME-Version: 1.0\r\n\r\nbody  \r\n".to_vec(),
        ),
    ];
    let mut mail = draft(a, "files-b@opentelex.test", "Files");
    for (name, data) in &files {
        let path = dir.path().join(name);
        std::fs::write(&path, data).unwrap();
        mail.attachments.push(path.to_str().unwrap().into());
    }
    app.queue(mail, now());

    for (view, account) in [(View::Inbox, b), (View::Sent, a)] {
        let thread = app.wait_for(view, account, "Files").await;
        assert!(thread.has_attachments);
        let message = app.store.thread(thread.id).unwrap().messages.remove(0);
        let names: Vec<&str> = message
            .attachments
            .iter()
            .map(|a| a.filename.as_str())
            .collect();
        assert_eq!(names, files.each_ref().map(|(name, _)| *name), "{view:?}");
        for (attachment, (name, data)) in message.attachments.iter().zip(&files) {
            let (meta, path) = app.store.attachment(attachment.id).unwrap();
            assert_eq!(meta.size, data.len() as i64, "{view:?} {name}");
            assert!(
                std::fs::read(path).unwrap() == *data,
                "{view:?}: {name} changed on the way"
            );
        }
    }
    app.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker"]
async fn a_wrong_password_asks_for_a_new_one() {
    let (dir, secrets) = temp();
    let email = "locked-out@opentelex.test";
    let server = &*SERVER;
    let wrong = opentelex_core::Credential::Password("swordfish".into());
    let refused = opentelex_sync::verify(&server.settings(email), &wrong).await;
    assert!(matches!(refused, Err(Error::Auth(_))), "{refused:?}");

    let app = App::open(dir.path(), &secrets);
    let id = app.add_with_password(server, email, "swordfish");
    let error = eventually("the auth status", || {
        let account = app.store.account(id).unwrap();
        (account.status == "auth").then_some(account.last_error)
    })
    .await;
    assert!(!error.unwrap_or_default().contains("swordfish"));

    app.auth.save_password(id, PASSWORD).unwrap();
    app.engine.sync_now(Some(id));
    eventually("a sync with the new password", || {
        app.store.account(id).unwrap().last_sync
    })
    .await;
    app.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker"]
async fn imap_encryption_is_checked() {
    let password = opentelex_core::Credential::Password(PASSWORD.into());
    for security in [Security::StartTls, Security::Tls] {
        let mut settings = SERVER.encrypted_settings("tls@opentelex.test", security);
        opentelex_sync::verify(&settings, &password).await.unwrap();
        // Only Proton Bridge may use a certificate nobody vouches for.
        settings.provider = "imap".into();
        let refused = opentelex_sync::verify(&settings, &password).await;
        let error = refused.unwrap_err();
        assert!(!matches!(error, Error::Auth(_)), "{error:?}");
        assert!(error.to_string().contains("certificate"), "{error}");
    }
}

/// The mail that `--example seed` offers for trying the app by hand.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker"]
async fn the_seeded_mail_is_shown_properly() {
    let (dir, secrets) = temp();
    seed::fill(&SERVER, now());
    let app = App::open(dir.path(), &secrets);
    let ann = app.add(&SERVER, ANN.1).await;
    let mei = app.add(&SERVER, MEI.1).await;

    let expected = seed::mail_for(ANN.1, now()).len();
    eventually("the whole backfill", || {
        let folders = app.store.folders().unwrap();
        let total: i64 = folders
            .iter()
            .filter(|f| f.account_id == ann)
            .map(|f| f.total)
            .sum();
        (total == expected as i64).then_some(())
    })
    .await;

    // Four messages from three people, one of them only in Sent.
    let flyers = app
        .wait_for(View::Inbox, ann, "Flyers for the spring")
        .await;
    assert_eq!(flyers.message_count, 4);
    let detail = app.store.thread(flyers.id).unwrap();
    let senders: Vec<&str> = detail
        .messages
        .iter()
        .map(|m| m.from.name.split(' ').next().unwrap())
        .collect();
    assert_eq!(senders, ["Bob", "Mei", "Ann", "Mei"]);

    let message = |account, subject: &str| {
        let thread = app.find(View::Inbox, account, subject).expect(subject);
        app.store.thread(thread.id).unwrap().messages.remove(0)
    };
    let letter = message(ann, "The last night ferry");
    // Two pictures; the two tracking pixels are dropped altogether.
    assert_eq!(letter.remote_images, 2);
    assert!(letter.unsubscribe.is_some());
    let html = letter.html.unwrap();
    for bad in [" src=\"http", "open.slowcoast", "metrics.mailer"] {
        assert!(!html.contains(bad), "{bad} in {html}");
    }

    let hostile = message(ann, HOSTILE_SUBJECT).html.unwrap().to_lowercase();
    for bad in [
        "<script",
        "<iframe",
        "<object",
        "<embed",
        "<form",
        "<base",
        "<meta",
        "<link",
        "onerror=",
        "onload=",
        "javascript:",
        "@import",
        " src=\"http",
        "url(http",
        "url(\"http",
        "url('http",
    ] {
        assert!(!hostile.contains(bad), "{bad} in {hostile}");
    }

    let chart = message(ann, "Visitor numbers");
    assert_eq!(app.store.inline_images(chart.id).unwrap().len(), 1);

    for (subject, from, text) in [
        (
            "\u{660e}\u{65e5}\u{306e}\u{4f1a}\u{8b70}",
            "\u{5c71}\u{7530}",
            "\u{4f1a}\u{8b70}\u{306f}10\u{6642}",
        ),
        (
            "Gr\u{fc}\u{df}e aus K\u{f6}ln",
            "J\u{fc}rgen Gro\u{df}",
            "5 \u{20ac} \u{2013} zahlst",
        ),
        (
            "\u{645}\u{648}\u{639}\u{62f}",
            "\u{644}\u{64a}\u{644}\u{649}",
            "\u{645}\u{631}\u{62d}\u{628}\u{627}",
        ),
        ("Votre re\u{e7}u", "Caisse", "au caf\u{e9}."),
    ] {
        let mail = message(mei, subject);
        assert_eq!(mail.from.name, from);
        assert!(mail.text.contains(text), "{subject}: {:?}", mail.text);
    }
    app.engine.stop().await;
}

/// Two computers with the same account, and nothing but the server between them.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker"]
async fn a_draft_moves_between_two_computers() {
    let (here, secrets) = temp();
    let (there, other_secrets) = temp();
    let me = "drafts@opentelex.test";
    let friend = "drafts-friend@opentelex.test";
    let one = App::open(here.path(), &secrets);
    let two = App::open(there.path(), &other_secrets);
    let id = one.add(&SERVER, me).await;
    two.add(&SERVER, me).await;
    let mut server = SERVER.mailbox(me);

    // The other computer looks when it is told to; polling takes minutes.
    let sees = async |app: &App, body: &str| {
        let mut asked = Instant::now();
        app.engine.sync_now(None);
        eventually(&format!("{body:?} on the other computer"), || {
            if asked.elapsed() > Duration::from_secs(2) {
                asked = Instant::now();
                app.engine.sync_now(None);
            }
            let drafts = app.store.drafts().unwrap();
            match &drafts[..] {
                [draft] if draft.body == body => Some(draft.clone()),
                _ => None,
            }
        })
        .await
    };
    let edit = |app: &App, draft: &Draft, body: &str| {
        let body = body.into();
        let saved = app
            .store
            .save_draft(&Draft {
                body,
                ..draft.clone()
            })
            .unwrap();
        app.store.save_draft(&saved).unwrap()
    };

    let file = here.path().join("plan é.bin");
    let bytes: Vec<u8> = (0..=255u8).cycle().take(70_001).collect();
    std::fs::write(&file, &bytes).unwrap();
    let first = Draft {
        attachments: vec![file.to_str().unwrap().into()],
        bcc: vec![Address {
            name: "Quiet".into(),
            email: "drafts-quiet@opentelex.test".into(),
        }],
        ..draft(id, friend, "Plan")
    };
    let mine = edit(&one, &first, "Begun here");
    let copy = sees(&two, "Begun here").await;
    assert_eq!((&copy.to, &copy.bcc), (&first.to, &first.bcc));
    assert_eq!(std::fs::read(&copy.attachments[0]).unwrap(), bytes);
    edit(&two, &copy, "Continued there");
    let back = sees(&one, "Continued there").await;
    assert_eq!(back.id, mine.id);
    // Sent on the first computer, it is gone from the second one and the server.
    one.queue(edit(&one, &back, "Finished here"), now());
    let mut inbox = SERVER.mailbox(friend);
    eventually("the mail", || {
        (inbox.uids("INBOX").unwrap().len() == 1).then_some(())
    })
    .await;
    eventually("no copy on the server", || {
        server.uids("Drafts").unwrap().is_empty().then_some(())
    })
    .await;
    two.engine.sync_now(None);
    eventually("no draft on the other computer", || {
        two.store.drafts().unwrap().is_empty().then_some(())
    })
    .await;
    assert!(one.store.drafts().unwrap().is_empty());
    assert!(
        two.find(View::All, 1, "Plan")
            .is_none_or(|t| t.message_count == 1)
    );
    one.engine.stop().await;
    two.engine.stop().await;
}
