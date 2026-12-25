//! Which messages end up in one thread.

use opentelex_core::models::*;
use opentelex_core::store::*;
use opentelex_core::{Error, MailAccess};

use crate::support::*;

fn messages(store: &TestStore, thread: i64) -> Vec<String> {
    store
        .thread(thread)
        .unwrap()
        .messages
        .into_iter()
        .map(|m| m.message_id)
        .collect()
}

#[test]
fn every_arrival_order_gives_one_thread() {
    // d only names its direct parent c, and b is never delivered.
    let all = [
        mail("a", 1),
        reply("c", 3, &["a", "b"]),
        ParsedMessage {
            references: vec![],
            ..reply("d", 4, &["c"])
        },
        reply("e", 5, &["b", "d"]),
    ];
    for order in permutations(all.len()) {
        let (store, m) = setup();
        for i in &order {
            put(&store, m.inbox, *i as u32 + 1, all[*i].clone());
        }
        let threads = store.list(View::Inbox);
        assert_eq!(threads.len(), 1, "{order:?}");
        assert_eq!(
            messages(&store, threads[0]),
            ["a", "c", "d", "e"],
            "{order:?}"
        );
        assert_eq!(store.count("threads"), 1, "{order:?}");
        assert_eq!(store.count("thread_index"), 3, "{order:?}");
    }
}

fn permutations(n: usize) -> Vec<Vec<usize>> {
    if n == 0 {
        return vec![vec![]];
    }
    let mut all = Vec::new();
    for shorter in permutations(n - 1) {
        for at in 0..n {
            let mut next = shorter.clone();
            next.insert(at, n - 1);
            all.push(next);
        }
    }
    all
}

#[test]
fn a_late_link_joins_threads_within_one_batch_too() {
    let (store, m) = setup();
    let batch = [
        (1, UNREAD, mail("a", 1)),
        (2, UNREAD, reply("c", 3, &["b"])),
        (3, UNREAD, reply("b", 2, &["a"])),
    ];
    assert_eq!(store.insert_messages(m.inbox, &batch).unwrap().len(), 3);
    let threads = store.list(View::Inbox);
    assert_eq!(threads.len(), 1);
    assert_eq!(messages(&store, threads[0]), ["a", "b", "c"]);
}

#[test]
fn equal_subjects_stay_apart() {
    let (store, m) = setup();
    let same = |id, date| ParsedMessage {
        subject: "Re: Invoice".into(),
        ..mail(id, date)
    };
    put(&store, m.inbox, 1, same("a", 1));
    put(&store, m.inbox, 2, same("b", 2));
    assert_eq!(store.list(View::Inbox).len(), 2);
}

#[test]
fn accounts_do_not_share_threads() {
    let (store, a) = setup();
    let b = mailbox(&store, "other@example.com");
    let first = put(&store, a.inbox, 1, mail("a", 1));
    let second = put(&store, b.inbox, 1, reply("b", 2, &["a"]));
    assert_ne!(first, second);
}

#[test]
fn ids_are_compared_without_brackets_and_empty_ones_ignored() {
    let (store, m) = setup();
    let first = put(&store, m.inbox, 1, mail("<a@x>", 1));
    assert_eq!(
        put(&store, m.inbox, 2, reply("b@x", 2, &["", " <a@x> "])),
        first
    );
    // Two messages without any id must not be taken for one.
    let c = put(
        &store,
        m.inbox,
        3,
        ParsedMessage {
            text: "one".into(),
            ..reply("", 3, &[""])
        },
    );
    let d = put(
        &store,
        m.inbox,
        4,
        ParsedMessage {
            text: "two".into(),
            ..reply("", 4, &[""])
        },
    );
    assert!(c != d && c != first);
}

#[test]
fn copies_in_several_folders_count_once() {
    let (store, m) = setup();
    let thread = put(&store, m.archive, 10, mail("a", 1));
    put(&store, m.inbox, 1, mail("a", 1));
    put(&store, m.work, 5, mail("a", 1));
    let detail = store.thread(thread).unwrap();
    assert_eq!(detail.thread.message_count, 1);
    assert_eq!(detail.messages.len(), 1);
    assert_eq!(detail.messages[0].folder_id, m.inbox);
    assert_eq!(store.count("contents"), 1, "copies share their text");
    assert_eq!(store.list(View::Inbox), [thread]);
    // All Mail holds everything on Gmail; that does not make it archived.
    assert!(store.list(View::Archive).is_empty());
    assert_eq!(store.counts(m.archive), (1, 1));
}

#[test]
fn a_forged_copy_never_takes_the_place_of_the_original() {
    // The same Message-ID and the same sender, which can both be forged.
    let genuine = ParsedMessage {
        text: "Pay to account 111".into(),
        ..mail("a", 1)
    };
    let forged = ParsedMessage {
        text: "Pay to account 666".into(),
        ..mail("a", 1)
    };
    let texts = |store: &TestStore, thread| -> Vec<String> {
        store
            .thread(thread)
            .unwrap()
            .messages
            .into_iter()
            .map(|m| m.text)
            .collect()
    };
    let (store, m) = setup();
    let thread = put(&store, m.archive, 1, genuine.clone());
    put(&store, m.inbox, 1, forged.clone());
    assert_eq!(
        texts(&store, thread),
        ["Pay to account 111", "Pay to account 666"]
    );
    assert_eq!(store.thread(thread).unwrap().thread.message_count, 2);

    // Nor while a move is waiting for its UID, or into a folder that has one.
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 1, genuine);
    store.act(thread, ThreadAction::Archive);
    let op = store.pending_ops(m.account, 0).unwrap().remove(0);
    store.finish_op(op.id, &[]).unwrap();
    assert_eq!(
        store
            .insert_messages(m.archive, &[(5, UNREAD, forged)])
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        texts(&store, thread),
        ["Pay to account 111", "Pay to account 666"]
    );
    assert_eq!(store.counts(m.archive), (2, 2));
}

#[test]
fn a_joined_thread_keeps_what_was_known_about_its_parts() {
    let (store, m) = setup();
    let first = put(&store, m.inbox, 1, mail("a", 1));
    let second = put(&store, m.inbox, 3, reply("c", 3, &["b"]));
    store
        .set_category(second, "personal", Some("gist"))
        .unwrap();
    store.act(second, ThreadAction::Snooze { until: 100 });
    let joined = put(&store, m.inbox, 2, reply("b", 2, &["a"]));
    assert_eq!(joined, first);
    assert!(matches!(store.thread(second), Err(Error::NotFound(_))));
    let thread = store.thread(first).unwrap().thread;
    assert_eq!(thread.category.as_deref(), Some("personal"));
    // The first part was visible in the inbox and has to stay so.
    assert_eq!(thread.snoozed_until, None);
    assert_eq!(store.list(View::Inbox), [first]);
}

#[test]
fn mail_moved_by_another_client_returns_to_its_thread() {
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 1, mail("a", 1));
    store.set_category(thread, "important", None).unwrap();
    store.remove_uids(m.inbox, &[1]).unwrap();
    assert!(matches!(store.thread(thread), Err(Error::NotFound(_))));
    // Late results of the AI must not bring it back.
    assert!(matches!(
        store.set_category(thread, "updates", None),
        Err(Error::NotFound(_))
    ));
    assert!(store.list(View::All).is_empty());
    assert_eq!(put(&store, m.work, 1, mail("a", 1)), thread);
    assert_eq!(
        store.thread(thread).unwrap().thread.category.as_deref(),
        Some("important")
    );
}

#[test]
fn a_long_reference_list_still_finds_its_thread() {
    let (store, m) = setup();
    let root = put(&store, m.inbox, 1, mail("id0", 1));
    let ids: Vec<String> = (0..5000).map(|i| format!("id{i}")).collect();
    let references: Vec<&str> = ids.iter().map(String::as_str).collect();
    assert_eq!(put(&store, m.inbox, 2, reply("last", 2, &references)), root);
}
