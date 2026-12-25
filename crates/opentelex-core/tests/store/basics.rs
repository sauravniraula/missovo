//! Opening, accounts, settings, folders and sync bookkeeping.

use opentelex_core::models::*;
use opentelex_core::store::*;
use opentelex_core::{Error, MailAccess};
use serde_json::json;

use crate::support::*;

#[cfg(unix)]
#[test]
fn files_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let mode =
        |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("new/Opentelex");
    let path = dir.join("opentelex.db");
    let store = Store::open(&path).unwrap();
    let mailbox = mailbox(&store, "me@example.com");
    let attachment = ParsedAttachment {
        data: b"x".to_vec(),
        ..Default::default()
    };
    put(
        &store,
        mailbox.inbox,
        1,
        ParsedMessage {
            attachments: vec![attachment],
            ..mail("a", 1)
        },
    );

    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&dir.join("opentelex-attachments")), 0o700);
    for name in ["opentelex.db", "opentelex.db-wal", "opentelex.db-shm"] {
        assert_eq!(mode(&dir.join(name)), 0o600, "{name}");
    }
    let thread = store.threads(&ThreadQuery::default()).unwrap().items[0].id;
    let id = store.thread(thread).unwrap().messages[0].attachments[0].id;
    assert_eq!(mode(&store.attachment(id).unwrap().1), 0o600);

    // A file left open by something else is tightened.
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    Store::open(&path).unwrap();
    assert_eq!(mode(&path), 0o600);
}

#[test]
fn a_newer_database_is_refused() {
    let store = empty();
    store.sql().pragma_update(None, "user_version", 99).unwrap();
    assert!(
        matches!(Store::open(&store.path()), Err(Error::Storage(m)) if m.contains("newer version"))
    );
}

#[test]
fn write_ahead_log_is_on() {
    let mode: String = empty()
        .sql()
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
}

#[test]
fn accounts() {
    let store = empty();
    let first = store
        .add_account(" Me@Example.com ", "Me", AuthKind::OAuth, &server())
        .unwrap();
    assert_eq!(
        (first.email.as_str(), first.status.as_str()),
        ("Me@Example.com", "idle")
    );
    assert_eq!(first.auth, AuthKind::OAuth);
    assert_eq!(first.server, server());
    assert!(matches!(
        store.add_account("me@example.com", "", AuthKind::Password, &server()),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        store.add_account("nonsense", "", AuthKind::Password, &server()),
        Err(Error::Invalid(_))
    ));
    let second = store
        .add_account("b@example.com", "B", AuthKind::Password, &server())
        .unwrap();
    assert_ne!(first.color, second.color);

    let changed = store
        .update_account(first.id, "New", "#000000", "Bye")
        .unwrap();
    assert_eq!(
        (changed.display_name.as_str(), changed.signature.as_str()),
        ("New", "Bye")
    );

    store.set_status(first.id, "idle", None, Some(77)).unwrap();
    store
        .set_status(first.id, "error", Some("offline"), None)
        .unwrap();
    let account = store.account(first.id).unwrap();
    assert_eq!(
        (account.last_error.as_deref(), account.last_sync),
        (Some("offline"), Some(77))
    );
    store.set_status(first.id, "idle", None, None).unwrap();
    assert_eq!(store.account(first.id).unwrap().last_error, None);
    assert!(matches!(
        store.set_status(999, "idle", None, None),
        Err(Error::NotFound(_))
    ));
    assert_eq!(store.accounts().unwrap().len(), 2);
}

#[test]
fn removing_an_account_leaves_nothing_behind() {
    let (store, a) = setup();
    let b = mailbox(&store, "other@example.com");
    let file = |data: &[u8]| ParsedAttachment {
        data: data.to_vec(),
        ..Default::default()
    };
    let with = |m: ParsedMessage, files| ParsedMessage {
        attachments: files,
        ..m
    };
    let thread = put(
        &store,
        a.inbox,
        1,
        with(mail("a", 1), vec![file(b"mine"), file(b"shared")]),
    );
    let kept = put(
        &store,
        b.inbox,
        1,
        with(mail("a", 1), vec![file(b"shared")]),
    );
    store.act(thread, ThreadAction::Star);
    let draft = Draft {
        account_id: a.account,
        to: vec![person("", "x@y.z")],
        ..Default::default()
    };
    let draft = store.save_draft(&draft).unwrap();
    store.queue_send(draft.id, 5).unwrap();

    store.remove_account(a.account).unwrap();
    assert!(matches!(
        store.remove_account(a.account),
        Err(Error::NotFound(_))
    ));
    assert_eq!(store.accounts().unwrap().len(), 1);
    assert_eq!(store.list(View::All), [kept]);
    assert_eq!(store.files().len(), 1);
    for table in [
        "contents",
        "bodies",
        "messages",
        "attachments",
        "threads",
        "fts_docsize",
    ] {
        assert_eq!(store.count(table), 1, "{table}");
    }
    for table in ["ops", "op_messages", "drafts", "outbox", "dead_files"] {
        assert_eq!(store.count(table), 0, "{table}");
    }
}

#[test]
fn settings() {
    let store = empty();
    assert_eq!(store.setting("ai").unwrap(), None);
    store.set_setting("ai", &json!({"model": "x"})).unwrap();
    store.set_setting("ai", &json!({"model": "y"})).unwrap();
    assert_eq!(store.setting("ai").unwrap(), Some(json!({"model": "y"})));
    store.set_setting("nothing", &json!(null)).unwrap();
    assert_eq!(store.setting("nothing").unwrap(), Some(json!(null)));
}

#[test]
fn folders_keep_their_id_and_follow_role_changes() {
    let (store, m) = setup();
    let thread = put(&store, m.work, 1, mail("a", 1));
    assert!(store.list(View::Archive).is_empty());
    let again = store
        .upsert_folder(m.account, "Work", "Old mail", FolderRole::Archive)
        .unwrap();
    assert_eq!(
        (again.id, again.name.as_str(), again.total),
        (m.work, "Old mail", 1)
    );
    assert_eq!(store.list(View::Archive), [thread]);
    assert!(matches!(
        store.upsert_folder(999, "x", "x", FolderRole::Other),
        Err(Error::NotFound(_))
    ));
}

#[test]
fn retain_folders_drops_the_rest_with_their_mail() {
    let (store, m) = setup();
    put(&store, m.work, 1, mail("gone", 1));
    let kept = put(&store, m.inbox, 1, mail("kept", 2));
    let moving = put(&store, m.inbox, 2, mail("moving", 3));
    // On its way to a folder that no longer exists: stays where it was.
    store.act(moving, ThreadAction::Move { folder_id: m.work });
    let paths: Vec<String> = ["INBOX", "Sent"].map(String::from).to_vec();
    store.retain_folders(m.account, &paths).unwrap();
    assert_eq!(store.folders().unwrap().len(), 2);
    assert_eq!(store.list(View::All), [moving, kept]);
    assert_eq!(store.counts(m.inbox), (2, 2));
    assert!(store.pending_ops(m.account, 0).unwrap().is_empty());
    // An empty list is a server hiccup, not a reason to wipe the account.
    assert!(store.retain_folders(m.account, &[]).is_err());
    assert_eq!(store.folders().unwrap().len(), 2);
}

#[test]
fn folder_state_and_uids() {
    let (store, m) = setup();
    assert_eq!(store.folder_state(m.inbox).unwrap(), FolderState::default());
    let state = FolderState {
        uid_validity: u32::MAX,
        uid_next: 9,
        highest_modseq: u64::MAX,
        lowest_uid: Some(3),
        backfill_done: true,
    };
    store.set_folder_state(m.inbox, &state).unwrap();
    assert_eq!(store.folder_state(m.inbox).unwrap(), state);
    assert!(matches!(store.folder_state(999), Err(Error::NotFound(_))));

    put_flagged(&store, m.inbox, 7, READ, mail("b", 2));
    put(&store, m.inbox, 3, mail("a", 1));
    assert_eq!(store.uids(m.inbox).unwrap(), [(3, UNREAD), (7, READ)]);
    // The same UID again only updates the flags.
    assert!(
        store
            .insert_messages(m.inbox, &[(3, READ, mail("a", 1))])
            .unwrap()
            .is_empty()
    );
    assert_eq!(store.uids(m.inbox).unwrap(), [(3, READ), (7, READ)]);

    store.reset_folder(m.inbox).unwrap();
    assert!(store.uids(m.inbox).unwrap().is_empty());
    assert_eq!(store.folder_state(m.inbox).unwrap(), FolderState::default());
    assert!(store.list(View::All).is_empty());
}

#[test]
fn unknown_folders_are_refused() {
    let (store, _) = setup();
    assert!(matches!(
        store.insert_messages(999, &[(1, UNREAD, mail("a", 1))]),
        Err(Error::NotFound(_))
    ));
    assert_eq!(store.count("contents"), 0);
}
