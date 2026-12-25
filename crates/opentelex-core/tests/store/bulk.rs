//! Summaries, filters for cleaning up, and changes to many conversations.

use opentelex_core::models::*;
use opentelex_core::store::*;
use opentelex_core::{Error, MailAccess};

use crate::support::*;

const DAY: i64 = 86_400;
/// 2024-01-01, noon in UTC, so that a time zone does not change the day much.
const Y2024: i64 = 1_704_110_400;
const NOW: i64 = 1_800_000_000;

fn from(email: &str, message: ParsedMessage) -> ParsedMessage {
    ParsedMessage {
        from: Some(person("Someone", email)),
        ..message
    }
}

fn news(id: &str, date: i64) -> ParsedMessage {
    ParsedMessage {
        bulk: true,
        ..from("news@shop.example", mail(id, date))
    }
}

fn file() -> Vec<ParsedAttachment> {
    vec![ParsedAttachment {
        filename: "bill.pdf".into(),
        data: vec![1],
        ..Default::default()
    }]
}

fn search(text: &str) -> ThreadQuery {
    ThreadQuery {
        search: Some(text.into()),
        ..Default::default()
    }
}

fn preview(store: &Store, text: &str, action: BulkAction) -> BatchPreview {
    store
        .preview_batch(&search(text), action, Include::default(), NOW)
        .unwrap()
}

/// Previews and applies. Returns the batch.
fn run(store: &Store, text: &str, action: BulkAction) -> String {
    let id = preview(store, text, action).id.unwrap();
    store.apply_batch(&id, NOW).unwrap();
    id
}

/// Plays the server: takes every change and says the new UIDs, or not.
fn sync(store: &Store, account: i64, tell: bool) {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1000);
    loop {
        let ops = store.pending_ops(account, i64::MAX).unwrap();
        if ops.is_empty() {
            return;
        }
        for op in ops {
            let uids: Vec<(i64, u32)> = match &op.kind {
                OpKind::Move { messages, .. } if tell => messages
                    .iter()
                    .map(|(id, _)| (*id, NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)))
                    .collect(),
                _ => Vec::new(),
            };
            store.finish_op(op.id, &uids).unwrap();
        }
    }
}

/// (synced, waiting, failed, changed since, gone)
fn state(store: &Store, id: &str) -> (i64, i64, i64, i64, i64) {
    let s = store.batch_status(id).unwrap();
    (s.synced, s.waiting, s.failed, s.changed_since, s.gone)
}

#[test]
fn exclusions_apply_to_the_whole_conversation() {
    let (store, m) = setup();
    let a = put(&store, m.inbox, 1, from("bot@github.com", mail("a", 1)));
    let b = put(&store, m.inbox, 2, from("ann@work.example", mail("b", 2)));
    // Started by Ann, answered by GitHub.
    let c = put(&store, m.inbox, 3, from("ann@work.example", mail("c", 3)));
    put(
        &store,
        m.inbox,
        4,
        from("bot@github.com", reply("c2", 4, &["c"])),
    );
    let invoice = ParsedMessage {
        subject: "Your invoices for May".into(),
        attachments: file(),
        ..from("shop@shop.example", mail("d", 5))
    };
    let d = put(&store, m.inbox, 5, invoice);
    for (query, expected) in [
        ("-from:github.com", vec![d, b]),
        ("-from:github.com -subject:invoice", vec![b]),
        ("-subject:\"invoice\"", vec![d, c, b, a]),
        ("from:ann -from:github.com", vec![b]),
        ("-from:github.com,shop.example", vec![b]),
        ("-has:attachment", vec![c, b, a]),
        ("-is:unread", vec![]),
        ("body -\"body of b\"", vec![d, c, a]),
        ("from:ann,shop.example", vec![d, c, b]),
        ("from:shop.example OR from:ann", vec![d, c, b]),
    ] {
        assert_eq!(store.find(query), expected, "{query}");
    }
}

#[test]
fn dates_of_any_message_and_of_the_latest() {
    let (store, m) = setup();
    let old = put(&store, m.inbox, 1, mail("old", Y2024));
    let long = put(&store, m.inbox, 2, mail("long", Y2024 + DAY));
    put(
        &store,
        m.inbox,
        3,
        reply("long2", Y2024 + 100 * DAY, &["long"]),
    );
    let new = put(&store, m.inbox, 4, mail("new", Y2024 + 90 * DAY));
    for (query, expected) in [
        // Any message, as it always was: the long one goes on after that day.
        ("before:2024-02-01", vec![long, old]),
        ("after:2024-02-01", vec![long, new]),
        ("latest_before:2024-02-01", vec![old]),
        ("latest_after:2024-02-01", vec![long, new]),
        ("-after:2024-02-01", vec![old]),
        ("-before:2024-02-01", vec![new]),
        ("before:2024-02-01 latest_after:2024-02-01", vec![long]),
        ("body latest_before:2024-02-01", vec![old]),
    ] {
        assert_eq!(store.find(query), expected, "{query}");
    }
}

#[test]
fn bulk_mail_has_the_headers_in_everything_received() {
    let (store, m) = setup();
    let letter = put(&store, m.inbox, 1, news("a", 1));
    let person = put(&store, m.inbox, 2, mail("b", 2));
    // Somebody answered on the list, without its headers.
    let mixed = put(&store, m.inbox, 3, news("c", 3));
    put(&store, m.inbox, 4, reply("c2", 4, &["c"]));
    // The user's own answer does not count.
    let answered = put(&store, m.inbox, 5, news("d", 5));
    put(&store, m.sent, 1, own(reply("d2", 6, &["d"])));
    assert_eq!(store.find("is:bulk"), [answered, letter]);
    assert_eq!(store.find("-is:bulk"), [mixed, person]);
}

#[test]
fn a_summary_counts_every_conversation_once() {
    let (store, m) = setup();
    for i in 0..5 {
        put(&store, m.inbox, i + 1, news(&format!("n{i}"), i as i64));
    }
    put_flagged(
        &store,
        m.inbox,
        6,
        READ,
        from("Offers@Shop.example", mail("o", 50)),
    );
    // Two senders, but the latest received message decides.
    put(&store, m.inbox, 7, mail("t", 60));
    put(
        &store,
        m.inbox,
        8,
        from("bob@work.example", reply("t2", 61, &["t"])),
    );
    put(&store, m.sent, 1, own(reply("t3", 62, &["t"])));
    put(&store, m.archive, 1, mail("elsewhere", 70));

    let query = ThreadQuery::default();
    let all = store.summarize(&query, GroupBy::Address).unwrap();
    assert_eq!((all.conversations, all.unread, all.bulk), (7, 6, 5));
    let shown: Vec<_> = all
        .groups
        .iter()
        .map(|g| (g.sender.as_str(), g.conversations, g.unread, g.bulk))
        .collect();
    assert_eq!(
        shown,
        [
            ("news@shop.example", 5, 5, 5),
            ("bob@work.example", 1, 1, 0),
            ("offers@shop.example", 1, 0, 0),
        ]
    );
    let first = &all.groups[0];
    assert_eq!((first.oldest, first.newest), (0, 4));
    assert_eq!(first.subjects, ["Subject n4", "Subject n3"]);

    let domains = store.summarize(&query, GroupBy::Domain).unwrap();
    assert_eq!(
        (
            domains.groups[0].sender.as_str(),
            domains.groups[0].conversations
        ),
        ("shop.example", 6)
    );
    // Every group can be asked for as it is, and gives the same number.
    for group in all.groups.iter().chain(&domains.groups) {
        let one = ThreadQuery {
            senders: vec![group.sender.to_uppercase()],
            ..Default::default()
        };
        assert_eq!(
            store.count_threads(&one).unwrap(),
            group.conversations,
            "{}",
            group.sender
        );
    }
    // Exact, unlike from:.
    let part = ThreadQuery {
        senders: vec!["hop.example".into(), "news@shop".into()],
        ..Default::default()
    };
    assert_eq!(store.count_threads(&part).unwrap(), 0);
}

#[test]
fn short_pages_match_the_long_ones() {
    let (store, m) = setup();
    for i in 0..23 {
        put(&store, m.inbox, i + 1, news(&format!("n{i}"), i as i64 / 2));
    }
    let mut query = ThreadQuery {
        limit: 10,
        ..search("body")
    };
    let mut seen = Vec::new();
    loop {
        assert_eq!(store.count_threads(&query).unwrap(), 23);
        let (lines, next) = store.thread_lines(&query).unwrap();
        assert_eq!(lines.last().unwrap().sender, "news@shop.example");
        seen.extend(lines.iter().map(|l| l.id));
        query.cursor = next;
        if query.cursor.is_none() {
            break;
        }
    }
    assert_eq!(seen, store.list(View::Inbox));
    assert_eq!(store.count_threads(&search("!?")).unwrap(), 0);
}

#[test]
fn a_preview_changes_nothing_and_says_what_it_leaves_out() {
    let (store, m) = setup();
    let plain = put(&store, m.inbox, 1, news("plain", 1));
    let star = Flags {
        seen: true,
        flagged: true,
    };
    let starred = put_flagged(&store, m.inbox, 2, star, news("starred", 2));
    let with_file = ParsedMessage {
        attachments: file(),
        ..news("file", 3)
    };
    let with_file = put(&store, m.inbox, 3, with_file);
    let both = ParsedMessage {
        attachments: file(),
        ..news("both", 4)
    };
    let both = put_flagged(&store, m.inbox, 4, star, both);
    let replied = put(&store, m.inbox, 5, news("replied", 5));
    put(&store, m.sent, 1, own(reply("r2", 6, &["replied"])));
    let before = store.list(View::Inbox);

    let seen = preview(&store, "from:shop.example", BulkAction::Trash);
    assert_eq!((seen.conversations, seen.unread), (1, 1));
    assert_eq!(
        seen.skipped,
        Skipped {
            total: 4,
            starred: 2,
            attachments: 2,
            replied: 1,
            unchanged: 0
        }
    );
    assert_eq!(seen.sample.len(), 1);
    assert_eq!(seen.sample[0].id, plain);
    assert_eq!(seen.senders[0].conversations, 1);
    assert_eq!(store.list(View::Inbox), before);
    assert!(store.pending_ops(m.account, i64::MAX).unwrap().is_empty());

    let everything = Include {
        starred: true,
        attachments: true,
        replied: true,
    };
    let query = search("from:shop.example");
    let seen = store
        .preview_batch(&query, BulkAction::Trash, everything, NOW)
        .unwrap();
    assert_eq!((seen.conversations, seen.skipped.total), (5, 0));
    let done = store.apply_batch(&seen.id.unwrap(), NOW).unwrap();
    assert_eq!((done.conversations, done.messages), (5, 6));
    let mut trash = store.list(View::Trash);
    trash.sort();
    assert_eq!(trash, [plain, starred, with_file, both, replied]);

    // Already there, or already read: no part of it.
    let seen = store
        .preview_batch(
            &ThreadQuery {
                view: View::Trash,
                ..Default::default()
            },
            BulkAction::Trash,
            everything,
            NOW,
        )
        .unwrap();
    assert_eq!((seen.id, seen.skipped.unchanged), (None, 5));
}

#[test]
fn only_what_the_preview_showed_is_changed() {
    let (store, m) = setup();
    let kept = put(&store, m.inbox, 1, news("kept", 1));
    let answered = put(&store, m.inbox, 2, news("answered", 2));
    let starred = put(&store, m.inbox, 3, news("starred", 3));
    let moved = put(&store, m.inbox, 4, news("moved", 4));
    let gone = put(&store, m.inbox, 5, news("gone", 5));
    let id = preview(&store, "is:bulk", BulkAction::Trash).id.unwrap();

    // All of this would match as well by now.
    let late = put(&store, m.inbox, 6, news("late", 6));
    put(
        &store,
        m.inbox,
        7,
        ParsedMessage {
            references: vec!["answered".into()],
            ..news("answered2", 7)
        },
    );
    store.act(starred, ThreadAction::Star);
    store.act(moved, ThreadAction::Move { folder_id: m.work });
    store.remove_uids(m.inbox, &[5]).unwrap();

    let done = store.apply_batch(&id, NOW).unwrap();
    assert_eq!((done.conversations, done.changed_since), (1, 4));
    assert_eq!(store.list(View::Trash), [kept]);
    assert_eq!(store.list(View::Inbox), [answered, late, starred]);
    assert!(store.thread(gone).is_err());
}

#[test]
fn a_preview_works_once_and_not_for_ever() {
    let (store, m) = setup();
    put(&store, m.inbox, 1, news("a", 1));
    let id = preview(&store, "is:bulk", BulkAction::Archive).id.unwrap();
    let e = store.apply_batch(&id, NOW + 30 * 60).unwrap_err();
    assert!(e.to_string().contains("expired"), "{e}");
    assert_eq!(store.list(View::Inbox).len(), 1);

    let id = preview(&store, "is:bulk", BulkAction::Archive).id.unwrap();
    // Another process can apply it, and then nobody else.
    store.again().apply_batch(&id, NOW + 30 * 60 - 1).unwrap();
    let e = store.apply_batch(&id, NOW).unwrap_err();
    assert!(e.to_string().contains("already"), "{e}");
    assert_eq!(store.list(View::Archive).len(), 1);

    let unknown = store.apply_batch("1", NOW).unwrap_err();
    assert!(matches!(unknown, Error::NotFound(_)));
    // What was only shown cannot be undone or followed.
    put(&store, m.inbox, 2, news("b", 2));
    let id = preview(&store, "is:bulk", BulkAction::Archive).id.unwrap();
    assert!(matches!(store.undo_batch(&id), Err(Error::NotFound(_))));
    assert!(matches!(store.batch_status(&id), Err(Error::NotFound(_))));
    // Old ones are forgotten.
    store
        .preview_batch(
            &search("is:bulk"),
            BulkAction::Trash,
            Include::default(),
            NOW + 31 * DAY,
        )
        .unwrap();
    assert_eq!(store.count("batches"), 1);
}

#[test]
fn undo_returns_every_message_to_its_own_folder() {
    for told in [None, Some(true), Some(false)] {
        let (store, m) = setup();
        let split = put(&store, m.inbox, 1, news("a", 1));
        put(
            &store,
            m.work,
            1,
            ParsedMessage {
                references: vec!["a".into()],
                ..news("a2", 2)
            },
        );
        let simple = put(&store, m.inbox, 2, news("b", 3));
        let snoozed = put(&store, m.inbox, 3, news("c", 4));
        let until = i64::MAX / 4;
        store.act(snoozed, ThreadAction::Snooze { until });
        let folders = |thread| -> Vec<i64> {
            let thread = store.thread(thread).unwrap();
            thread.messages.iter().map(|m| m.folder_id).collect()
        };

        let query = ThreadQuery {
            view: View::All,
            ..search("is:bulk")
        };
        let seen = store
            .preview_batch(&query, BulkAction::Trash, Include::default(), NOW)
            .unwrap();
        let id = seen.id.unwrap();
        let done = store.apply_batch(&id, NOW).unwrap();
        assert_eq!((done.conversations, done.messages), (3, 4));
        assert_eq!(folders(split), [m.trash, m.trash]);
        assert_eq!(state(&store, &id), (0, 4, 0, 0, 0));
        if let Some(tell) = told {
            sync(&store, m.account, tell);
            // Taken without saying where to: not certain until it turns up.
            let expected = if tell { (4, 0) } else { (0, 4) };
            let (synced, waiting, ..) = state(&store, &id);
            assert_eq!((synced, waiting), expected);
        }
        // Mail that arrives after the change has no part in it.
        put(
            &store,
            m.inbox,
            9,
            ParsedMessage {
                references: vec!["b".into()],
                ..news("b2", 9)
            },
        );

        let undone = store.undo_batch(&id).unwrap();
        assert_eq!(
            (undone.conversations, undone.messages, undone.left),
            (3, 4, 0)
        );
        assert_eq!(folders(split), [m.inbox, m.work], "{told:?}");
        assert_eq!(folders(simple), [m.inbox, m.inbox]);
        assert_eq!(
            store.thread(snoozed).unwrap().thread.snoozed_until,
            Some(until)
        );
        let e = store.undo_batch(&id).unwrap_err();
        assert!(e.to_string().contains("already"), "{e}");
        sync(&store, m.account, true);
        if told != Some(false) {
            assert_eq!(state(&store, &id), (4, 0, 0, 0, 0), "{told:?}");
        }
    }
}

#[test]
fn undo_respects_what_the_user_did_since() {
    let (store, m) = setup();
    let a = put(&store, m.inbox, 1, news("a", 1));
    let b = put(&store, m.inbox, 2, news("b", 2));
    let read = run(&store, "is:bulk", BulkAction::Read);
    let id = run(&store, "is:bulk", BulkAction::Trash);
    sync(&store, m.account, true);
    // Took one out of the trash and filed it.
    store.act(a, ThreadAction::Move { folder_id: m.work });
    assert_eq!(state(&store, &id), (1, 1, 0, 0, 0));
    sync(&store, m.account, true);
    assert_eq!(state(&store, &id), (1, 0, 0, 1, 0));
    let undone = store.undo_batch(&id).unwrap();
    assert_eq!((undone.messages, undone.left), (1, 1));
    assert_eq!(store.thread(a).unwrap().messages[0].folder_id, m.work);
    assert_eq!(store.thread(b).unwrap().messages[0].folder_id, m.inbox);

    // Batches are independent of each other.
    store.act(a, ThreadAction::Unread);
    let undone = store.undo_batch(&read).unwrap();
    assert_eq!((undone.messages, undone.left), (1, 1));
    assert!(store.thread(a).unwrap().thread.unread && store.thread(b).unwrap().thread.unread);
}

#[test]
fn reading_is_undone_only_where_it_was_unread() {
    let (store, m) = setup();
    let read = put_flagged(&store, m.inbox, 1, READ, news("a", 1));
    let unread = put(&store, m.inbox, 2, news("b", 2));
    let seen = preview(&store, "is:bulk", BulkAction::Read);
    assert_eq!((seen.conversations, seen.skipped.unchanged), (1, 1));
    let id = seen.id.unwrap();
    store.apply_batch(&id, NOW).unwrap();
    assert!(!store.thread(unread).unwrap().thread.unread);
    assert_eq!(state(&store, &id), (0, 1, 0, 0, 0));
    sync(&store, m.account, true);
    assert_eq!(state(&store, &id), (1, 0, 0, 0, 0));
    store.undo_batch(&id).unwrap();
    assert_eq!(state(&store, &id), (0, 1, 0, 0, 0));
    assert!(store.thread(unread).unwrap().thread.unread);
    assert!(!store.thread(read).unwrap().thread.unread);
}

#[test]
fn refused_changes_are_never_reported_as_done() {
    let (store, m) = setup();
    for i in 0..600 {
        put(&store, m.inbox, i + 1, news(&format!("n{i}"), i as i64));
    }
    let id = run(&store, "is:bulk", BulkAction::Trash);
    // In portions, each small enough for one command.
    let ops = store.pending_ops(m.account, i64::MAX).unwrap();
    let sizes: Vec<usize> = ops
        .iter()
        .map(|op| match &op.kind {
            OpKind::Move { messages, .. } => messages.len(),
            _ => 0,
        })
        .collect();
    assert_eq!(sizes, [250, 250, 100]);
    let OpKind::Move { messages, .. } = &ops[0].kind else {
        panic!()
    };
    let uids: Vec<(i64, u32)> = messages.iter().map(|(id, uid)| (*id, *uid)).collect();
    store.finish_op(ops[0].id, &uids).unwrap();
    store.fail_op(ops[1].id, "no space left", None).unwrap();
    store
        .fail_op(ops[2].id, "try later", Some(i64::MAX - 1))
        .unwrap();

    let status = store.batch_status(&id).unwrap();
    assert_eq!(
        (status.synced, status.waiting, status.failed),
        (250, 100, 250)
    );
    assert_eq!(status.waiting_in, [(m.account, 100)]);
    assert_eq!(status.retrying, ["try later"]);
    assert_eq!(status.failures.len(), 20);
    assert_eq!(status.failures[0].error, "no space left");
    assert_eq!(status.failures[0].sender, "news@shop.example");
    assert_eq!(store.count_threads(&ThreadQuery::default()).unwrap(), 250);

    // Undo brings back the rest; what was refused is there already.
    let undone = store.undo_batch(&id).unwrap();
    assert_eq!((undone.messages, undone.left), (350, 250));
    assert_eq!(store.count_threads(&ThreadQuery::default()).unwrap(), 600);
    // Refusing the way back is a failure as well.
    for op in store.pending_ops(m.account, 0).unwrap() {
        store.fail_op(op.id, "trash is read-only", None).unwrap();
    }
    let status = store.batch_status(&id).unwrap();
    assert_eq!(
        (status.synced, status.waiting, status.failed),
        (250, 100, 250)
    );
    assert_eq!(status.failures[0].error, "trash is read-only");
    let trash = ThreadQuery {
        view: View::Trash,
        ..Default::default()
    };
    assert_eq!(store.count_threads(&trash).unwrap(), 250);
}

#[test]
fn a_rebuilt_folder_leaves_the_rest_unknown() {
    let (store, m) = setup();
    put(&store, m.inbox, 1, news("a", 1));
    let id = run(&store, "is:bulk", BulkAction::Trash);
    store.reset_folder(m.inbox).unwrap();
    assert_eq!(state(&store, &id), (0, 0, 0, 0, 1));
    assert_eq!(store.undo_batch(&id).unwrap().left, 1);
}

/// Gmail has a second copy of everything in All Mail.
#[test]
fn copies_in_several_folders_count_once_and_return() {
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 1, news("a", 1));
    store
        .insert_messages(m.archive, &[(1, UNREAD, news("a", 1))])
        .unwrap();
    for action in [BulkAction::Trash, BulkAction::Archive] {
        let id = run(&store, "is:bulk", action);
        sync(&store, m.account, true);
        assert_eq!(state(&store, &id), (1, 0, 0, 0, 0), "{action:?}");
        assert!(store.list(View::Inbox).is_empty());
        assert_eq!(store.undo_batch(&id).unwrap().messages, 1);
        assert_eq!(store.list(View::Inbox), [thread], "{action:?}");
        sync(&store, m.account, true);
        assert_eq!(state(&store, &id), (1, 0, 0, 0, 0), "{action:?}");
    }
}

#[test]
fn an_account_without_the_folder_is_named_before_anything_moves() {
    let store = empty();
    let account = store
        .add_account("bare@example.com", "Me", AuthKind::Password, &server())
        .unwrap()
        .id;
    let inbox = store
        .upsert_folder(account, "INBOX", "INBOX", FolderRole::Inbox)
        .unwrap()
        .id;
    put(&store, inbox, 1, news("a", 1));
    let e = store
        .preview_batch(
            &search("is:bulk"),
            BulkAction::Archive,
            Include::default(),
            NOW,
        )
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("bare@example.com") && e.contains("an archive folder"),
        "{e}"
    );
    assert!(preview(&store, "is:bulk", BulkAction::Read).id.is_some());
}

/// A database made by version 0.1.2 opens, keeps its mail, and knows what it
/// can about bulk mail; the rest is filled in from the server.
#[test]
fn an_older_database_is_brought_up_to_date() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("opentelex.db");
    let old = rusqlite::Connection::open(&path).unwrap();
    old.execute_batch(include_str!("../../src/store/schema.sql"))
        .unwrap();
    old.execute_batch(
        "PRAGMA user_version = 1;
         INSERT INTO accounts (id, email, display_name, color, auth, server) VALUES (1, 'me@example.com', 'Me', '', '\"password\"', '{}');
         INSERT INTO folders (id, account_id, path, name, role) VALUES (1, 1, 'INBOX', 'INBOX', 'inbox');",
    )
    .unwrap();
    for (id, unsubscribe) in [(1, Some("https://x.test/u")), (2, None), (3, None)] {
        old.execute("INSERT INTO threads (id, account_id, date, message_count, unread) VALUES (?1, 1, ?1, 1, 1)", [id])
            .unwrap();
        old.execute(
            "INSERT INTO thread_index (bucket, date, thread_id, account_id, unread) VALUES (-1, ?1, ?1, 1, 1)",
            [id],
        )
        .unwrap();
        old.execute(
            "INSERT INTO contents (id, account_id, thread_id, message_id, hash, from_name, from_email, subject, date, snippet,
                 outgoing, has_attachments, remote_images, recipients, cc, reply_to, refs, unsubscribe)
             VALUES (?1, 1, ?1, ?1, '', '', 'a@b.test', '', ?1, '', 0, 0, 0, '[]', '[]', '[]', '[]', ?2)",
            rusqlite::params![id, unsubscribe],
        )
        .unwrap();
        old.execute(
            "INSERT INTO messages (content_id, folder_id, seen, flagged, srv_folder_id, uid, srv_seen, srv_flagged)
             VALUES (?1, 1, 0, 0, 1, ?1, 0, 0)",
            [id],
        )
        .unwrap();
    }
    drop(old);

    let store = Store::open(&path).unwrap();
    let bulk = || {
        let page = store.thread_lines(&ThreadQuery {
            limit: 9,
            ..search("is:bulk")
        });
        page.unwrap().0.iter().map(|l| l.id).collect::<Vec<_>>()
    };
    let unchecked = || {
        let summary = store.summarize(&ThreadQuery::default(), GroupBy::Address);
        summary.unwrap().unchecked
    };
    assert_eq!(
        ids(&store.threads(&ThreadQuery::default()).unwrap()),
        [3, 2, 1]
    );
    assert_eq!((bulk(), unchecked()), (vec![1], 2));
    assert_eq!(store.unknown_bulk(1, None, 1).unwrap(), [3]);
    assert_eq!(store.unknown_bulk(1, Some(3), 9).unwrap(), [2]);
    // Never overwrites what is known.
    store
        .set_bulk(1, &[(1, false), (2, true), (77, true)])
        .unwrap();
    assert_eq!((bulk(), unchecked()), (vec![2, 1], 1));
    store.set_bulk(1, &[(3, false)]).unwrap();
    assert!(store.unknown_bulk(1, None, 9).unwrap().is_empty());
    drop(store);
    assert!(Store::open(&path).is_ok(), "and only once");
}
