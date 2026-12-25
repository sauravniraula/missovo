//! Several stores on one file, in this process and in others.

use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use opentelex_core::MailAccess;
use opentelex_core::models::*;
use opentelex_core::store::*;
use serde_json::json;

use crate::support::*;

/// Runs `child_process` below as a process of its own.
fn spawn(store: &TestStore, job: &str) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "processes::child_process", "--nocapture"])
        .env("OPENTELEX_TEST_JOB", job)
        .env("OPENTELEX_TEST_DB", store.path())
        .stdout(Stdio::null())
        .spawn()
        .unwrap()
}

/// The other process. Does nothing in a normal test run.
#[test]
fn child_process() {
    let Ok(job) = std::env::var("OPENTELEX_TEST_JOB") else {
        return;
    };
    let store = Store::open(std::env::var_os("OPENTELEX_TEST_DB").unwrap().as_ref()).unwrap();
    match job.as_str() {
        "setting" => store.set_setting("from", &json!("child")).unwrap(),
        "account" => {
            let account = &store.accounts().unwrap()[0];
            store
                .update_account(account.id, "Renamed", "#123456", "Regards")
                .unwrap();
        }
        "claim and hang" => {
            assert_eq!(store.claim_sends(now()).unwrap().len(), 1);
            store.set_setting("claimed", &json!(true)).unwrap();
            std::thread::sleep(Duration::from_secs(120));
        }
        "claim" => {
            let mut mine = Vec::new();
            for _ in 0..200 {
                mine.extend(store.claim_sends(now()).unwrap().into_iter().map(|i| i.id));
            }
            store
                .set_setting(&format!("claims {}", std::process::id()), &json!(mine))
                .unwrap();
            // Alive until the others are done as well.
            wait_for(|| store.setting("done").unwrap().is_some());
        }
        "write" => {
            let folder = store.folders().unwrap()[0].id;
            for i in 0..50 {
                let id = format!("{}-{i}", std::process::id());
                store
                    .insert_messages(
                        folder,
                        &[(std::process::id() * 100 + i, UNREAD, mail(&id, 1))],
                    )
                    .unwrap();
            }
        }
        other => panic!("{other}"),
    }
}

fn now() -> i64 {
    std::time::UNIX_EPOCH.elapsed().unwrap().as_secs() as i64
}

fn wait_for(mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(100),
            "waited too long"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn queue_mail(store: &TestStore, m: &Mailbox, count: usize) {
    for _ in 0..count {
        let draft = Draft {
            account_id: m.account,
            to: vec![person("", "a@b.c")],
            ..Default::default()
        };
        let id = store.save_draft(&draft).unwrap().id;
        store.queue_send(id, 1).unwrap();
    }
}

#[test]
fn the_counter_sees_every_writer() {
    let (store, _) = setup();
    let other = store.again();
    let mut last = store.change_counter().unwrap();
    assert_eq!(store.change_counter().unwrap(), last);
    let mut changed = |what: &str| {
        let next = store.change_counter().unwrap();
        assert_ne!(next, last, "{what}");
        assert_eq!(store.change_counter().unwrap(), next);
        last = next;
    };
    store.set_setting("a", &json!(1)).unwrap();
    changed("this instance");
    other.set_setting("a", &json!(2)).unwrap();
    changed("another instance");
    assert!(spawn(&store, "setting").wait().unwrap().success());
    changed("another process");
    assert_eq!(store.setting("from").unwrap(), Some(json!("child")));
}

#[test]
fn reading_and_idle_writes_leave_the_counter_alone() {
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 1, mail("a", 1));
    let before = store.change_counter().unwrap();
    store.thread(thread).unwrap();
    store.set_status(m.account, "idle", None, None).unwrap();
    store
        .set_folder_state(m.inbox, &FolderState::default())
        .unwrap();
    store.sync_flags(m.inbox, &[(1, UNREAD)]).unwrap();
    store.pending_ops(m.account, 0).unwrap();
    store.claim_sends(0).unwrap();
    store.wake_snoozed(0).unwrap();
    store.remove_uids(m.inbox, &[]).unwrap();
    store.act(thread, ThreadAction::Unstar);
    assert_eq!(store.change_counter().unwrap(), before);
}

#[test]
fn accounts_can_be_changed_from_either_process() {
    let (store, m) = setup();
    assert!(spawn(&store, "account").wait().unwrap().success());
    let account = store.account(m.account).unwrap();
    assert_eq!(
        (account.display_name.as_str(), account.signature.as_str()),
        ("Renamed", "Regards")
    );
    // Neither side overwrites what the other one keeps up to date.
    store
        .set_status(m.account, "error", Some("offline"), Some(5))
        .unwrap();
    let other = store.again();
    other
        .update_account(m.account, "Again", "#000000", "")
        .unwrap();
    let account = store.account(m.account).unwrap();
    assert_eq!(
        (
            account.display_name.as_str(),
            account.status.as_str(),
            account.last_sync
        ),
        ("Again", "error", Some(5))
    );
}

#[test]
fn many_processes_never_claim_a_mail_twice() {
    let (store, m) = setup();
    queue_mail(&store, &m, 40);
    let mut children: Vec<Child> = (0..4).map(|_| spawn(&store, "claim")).collect();
    let claims = || {
        let sql = store.sql();
        let mut stmt = sql
            .prepare("SELECT value FROM settings WHERE key LIKE 'claims %'")
            .unwrap();
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
        rows.map(|r| serde_json::from_str::<Vec<i64>>(&r.unwrap()).unwrap())
            .collect::<Vec<_>>()
    };
    wait_for(|| claims().len() == 4);
    let mut all = claims().concat();
    all.sort();
    let queued: Vec<i64> = store.outbox().unwrap().iter().map(|i| i.id).collect();
    assert_eq!(all, queued);
    assert!(
        store
            .outbox()
            .unwrap()
            .iter()
            .all(|i| i.last_error.is_none()),
        "nobody was taken for dead"
    );
    store.set_setting("done", &json!(true)).unwrap();
    assert!(children.iter_mut().all(|c| c.wait().unwrap().success()));
}

#[test]
fn a_killed_sender_is_noticed_at_once() {
    let (store, m) = setup();
    queue_mail(&store, &m, 1);
    let mut child = spawn(&store, "claim and hang");
    wait_for(|| store.setting("claimed").unwrap().is_some());
    assert!(store.claim_sends(now()).unwrap().is_empty());
    assert_eq!(store.outbox().unwrap()[0].last_error, None, "still sending");
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(store.claim_sends(now()).unwrap().is_empty());
    assert!(
        store.outbox().unwrap()[0]
            .last_error
            .as_deref()
            .unwrap()
            .contains("interrupted")
    );
}

#[test]
fn processes_write_at_the_same_time() {
    let (store, m) = setup();
    let mut children: Vec<Child> = (0..3).map(|_| spawn(&store, "write")).collect();
    std::thread::scope(|scope| {
        for i in 0..2u32 {
            let store = store.again();
            scope.spawn(move || {
                for j in 0..50 {
                    put(
                        &store,
                        m.inbox,
                        1 + i * 100 + j,
                        mail(&format!("t{i}-{j}"), 1),
                    );
                }
            });
        }
    });
    assert!(children.iter_mut().all(|c| c.wait().unwrap().success()));
    assert_eq!(store.counts(m.inbox), (250, 250));
    let ok: String = store
        .sql()
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ok, "ok");
}

#[test]
fn opening_a_new_file_from_many_threads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("opentelex.db");
    std::thread::scope(|scope| {
        for i in 0..8 {
            let path = &path;
            scope.spawn(move || {
                Store::open(path)
                    .unwrap()
                    .set_setting(&i.to_string(), &json!(i))
                    .unwrap()
            });
        }
    });
    let store = Store::open(&path).unwrap();
    assert!((0..8).all(|i: i32| store.setting(&i.to_string()).unwrap() == Some(json!(i))));
}

#[test]
fn readers_do_not_wait_for_a_writer() {
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 1, mail("a", 1));
    let sql = store.sql();
    sql.execute_batch("BEGIN IMMEDIATE; UPDATE threads SET subject = 'half done'")
        .unwrap();
    let start = Instant::now();
    assert_eq!(store.list(View::Inbox), [thread]);
    assert_eq!(store.thread(thread).unwrap().thread.subject, "Subject a");
    store.folders().unwrap();
    store.change_counter().unwrap();
    assert!(start.elapsed() < Duration::from_secs(5));

    // Nor within one instance, while a batch is being stored.
    sql.execute_batch("ROLLBACK").unwrap();
    let batch: Vec<_> = (0..3000)
        .map(|i| (i + 10, UNREAD, mail(&format!("m{i}"), 1)))
        .collect();
    let done = AtomicBool::new(false);
    let mut reads = 0;
    std::thread::scope(|scope| {
        scope.spawn(|| {
            store.insert_messages(m.inbox, &batch).unwrap();
            done.store(true, Ordering::SeqCst);
        });
        while !done.load(Ordering::SeqCst) {
            // All or nothing of the batch.
            assert!(matches!(store.counts(m.inbox).1, 1 | 3001));
            reads += 1;
        }
    });
    assert!(reads > 1);
}
