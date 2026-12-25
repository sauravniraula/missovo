//! Actions, the queue behind them, and folder counts.

use opentelex_core::models::*;
use opentelex_core::store::*;
use opentelex_core::{Error, MailAccess};

use crate::support::*;

fn kinds(store: &TestStore, account: i64) -> Vec<OpKind> {
    store
        .pending_ops(account, 0)
        .unwrap()
        .into_iter()
        .map(|op| op.kind)
        .collect()
}

/// Compact form: "move INBOX>Archive 1,2" or "flags INBOX 1 +seen -flagged".
fn ops(store: &TestStore, account: i64) -> Vec<String> {
    let sign = |value: Option<bool>, name: &str| match value {
        Some(true) => format!(" +{name}"),
        Some(false) => format!(" -{name}"),
        None => String::new(),
    };
    let list = |uids: Vec<String>| uids.join(",");
    kinds(store, account)
        .into_iter()
        .map(|kind| match kind {
            OpKind::SetFlags {
                folder,
                uids,
                seen,
                flagged,
            } => format!(
                "flags {folder} {}{}{}",
                list(uids.iter().map(u32::to_string).collect()),
                sign(seen, "seen"),
                sign(flagged, "flagged")
            ),
            OpKind::Move { from, to, messages } => {
                format!(
                    "move {from}>{to} {}",
                    list(messages.iter().map(|m| m.1.to_string()).collect())
                )
            }
        })
        .collect()
}

fn finish_all(store: &TestStore, account: i64) {
    for op in store.pending_ops(account, 0).unwrap() {
        store.finish_op(op.id, &[]).unwrap();
    }
}

/// Gmail: every message is in All Mail too, and no folder is an archive of its own.
fn gmail() -> (TestStore, Mailbox, i64) {
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 1, mail("a", 1));
    put(&store, m.archive, 101, mail("a", 1));
    (store, m, thread)
}

#[test]
fn archive_moves_the_inbox_part_only() {
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 1, mail("a", 1));
    put_flagged(&store, m.sent, 7, READ, own(reply("b", 2, &["a"])));
    put(&store, m.inbox, 2, reply("c", 3, &["b"]));
    let other = put(&store, m.inbox, 3, mail("x", 4));

    store
        .apply(&[thread, other], &ThreadAction::Archive)
        .unwrap();
    assert!(store.list(View::Inbox).is_empty());
    assert_eq!(store.list(View::Archive), [other, thread]);
    assert_eq!(store.list(View::Sent), [thread]);
    assert_eq!(
        (
            store.counts(m.inbox),
            store.counts(m.archive),
            store.counts(m.sent)
        ),
        ((0, 0), (3, 3), (0, 1))
    );
    // One op for the folder, over both threads.
    assert_eq!(ops(&store, m.account), ["move INBOX>Archive 1,2,3"]);
}

#[test]
fn archive_needs_an_archive_folder() {
    let store = empty();
    let account = store
        .add_account("me@example.com", "", AuthKind::Password, &server())
        .unwrap()
        .id;
    let inbox = store
        .upsert_folder(account, "INBOX", "Inbox", FolderRole::Inbox)
        .unwrap()
        .id;
    let thread = put(&store, inbox, 1, mail("a", 1));
    for action in [
        ThreadAction::Archive,
        ThreadAction::Trash,
        ThreadAction::Spam,
    ] {
        let error = store.apply(&[thread], &action).unwrap_err();
        assert!(
            matches!(&error, Error::Invalid(m) if m.contains("does not have")),
            "{error}"
        );
    }
    assert_eq!(store.list(View::Inbox), [thread]);
    assert!(store.pending_ops(account, 0).unwrap().is_empty());
}

#[test]
fn an_error_in_a_selection_changes_nothing() {
    let (store, a) = setup();
    let account = store
        .add_account("bare@example.com", "", AuthKind::Password, &server())
        .unwrap()
        .id;
    let bare = store
        .upsert_folder(account, "INBOX", "Inbox", FolderRole::Inbox)
        .unwrap()
        .id;
    let first = put(&store, a.inbox, 1, mail("a", 1));
    let second = put(&store, bare, 1, mail("b", 2));
    assert!(
        store
            .apply(&[first, second], &ThreadAction::Archive)
            .is_err()
    );
    assert_eq!(store.list(View::Inbox), [second, first]);
    assert!(store.pending_ops(a.account, 0).unwrap().is_empty());
}

#[test]
fn unknown_threads() {
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 1, mail("a", 1));
    assert!(matches!(
        store.apply(&[999], &ThreadAction::Read),
        Err(Error::NotFound(_))
    ));
    // One that is gone does not stop the others.
    store.apply(&[999, thread], &ThreadAction::Read).unwrap();
    assert!(!store.thread(thread).unwrap().thread.unread);
    store.apply(&[], &ThreadAction::Read).unwrap();
}

#[test]
fn trash_and_back() {
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 1, mail("a", 1));
    put_flagged(&store, m.sent, 7, READ, own(reply("b", 2, &["a"])));
    store.act(thread, ThreadAction::Trash);
    assert_eq!(store.list(View::Trash), [thread]);
    for view in [View::Inbox, View::All, View::Sent] {
        assert!(store.list(view).is_empty(), "{view:?}");
    }
    assert_eq!(store.counts(m.trash), (1, 2));
    finish_all(&store, m.account);

    // Already there: nothing happens.
    store.act(thread, ThreadAction::Trash);
    assert!(ops(&store, m.account).is_empty());

    // Each message returns to where it belongs.
    store.act(thread, ThreadAction::Inbox);
    assert_eq!(
        (
            store.counts(m.inbox),
            store.counts(m.sent),
            store.counts(m.trash)
        ),
        ((1, 1), (0, 1), (0, 0))
    );
}

#[test]
fn restore_returns_every_message_to_its_own_folder() {
    use ThreadAction::*;
    for action in [Trash, Spam, Archive, Move { folder_id: 0 }] {
        for confirmed in [false, true] {
            let (store, m) = setup();
            let action = match &action {
                Move { .. } => Move {
                    folder_id: m.archive,
                },
                other => other.clone(),
            };
            let thread = put(&store, m.inbox, 1, mail("a", 1));
            put(&store, m.work, 1, reply("b", 2, &["a"]));
            put_flagged(&store, m.sent, 1, READ, own(reply("c", 3, &["b"])));
            let counts =
                || [m.inbox, m.work, m.sent, m.archive, m.trash, m.spam].map(|f| store.counts(f).1);
            let before = counts();
            store.act(thread, action.clone());
            assert_ne!(counts(), before);
            if confirmed {
                let mut uid = 100;
                for op in store.pending_ops(m.account, 0).unwrap() {
                    let OpKind::Move { messages, .. } = &op.kind else {
                        panic!()
                    };
                    let uids: Vec<_> = messages.iter().map(|(id, old)| (*id, uid + old)).collect();
                    uid += 100;
                    store.finish_op(op.id, &uids).unwrap();
                }
            }
            store.act(thread, Restore);
            assert_eq!(counts(), before, "{action:?} {confirmed}");
            // On the server too: nothing to do, or the way back.
            let back = ops(&store, m.account);
            assert_eq!(back.is_empty(), !confirmed, "{back:?}");
            assert!(back.iter().all(|op| op.starts_with("move ")), "{back:?}");
            // Once is enough.
            store.act(thread, Restore);
            assert_eq!(counts(), before);
        }
    }
}

#[test]
fn restore_of_filed_mail_does_not_use_the_inbox() {
    let (store, m) = setup();
    let thread = put(&store, m.work, 1, mail("a", 1));
    store.act(thread, ThreadAction::Restore);
    assert_eq!(
        store.counts(m.work),
        (1, 1),
        "nothing recorded, nothing done"
    );
    store.act(thread, ThreadAction::Trash);
    finish_all(&store, m.account);
    store
        .insert_messages(m.trash, &[(8, UNREAD, mail("a", 1))])
        .unwrap();
    store.act(thread, ThreadAction::Restore);
    assert_eq!(ops(&store, m.account), ["move Trash>Work 8"]);
    assert_eq!(
        (store.counts(m.inbox), store.counts(m.work)),
        ((0, 0), (1, 1))
    );
}

#[test]
fn restore_undoes_the_last_action_only() {
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 1, mail("a", 1));
    store.act(thread, ThreadAction::Archive);
    finish_all(&store, m.account);
    put(&store, m.inbox, 2, reply("b", 2, &["a"]));
    store.act(thread, ThreadAction::Archive);
    store.act(thread, ThreadAction::Restore);
    assert_eq!(
        (store.counts(m.inbox), store.counts(m.archive)),
        ((1, 1), (1, 1))
    );
}

#[test]
fn restore_on_gmail() {
    for confirmed in [false, true] {
        for action in [ThreadAction::Archive, ThreadAction::Trash] {
            let (store, m, thread) = gmail();
            store.act(thread, action.clone());
            if confirmed {
                finish_all(&store, m.account);
                if store.counts(m.trash).1 > 0 {
                    store
                        .insert_messages(m.trash, &[(5, UNREAD, mail("a", 1))])
                        .unwrap();
                }
            }
            store.act(thread, ThreadAction::Restore);
            assert_eq!(store.list(View::Inbox), [thread], "{action:?} {confirmed}");
            assert!(store.list(View::Trash).is_empty());
            assert_eq!(ops(&store, m.account).len(), usize::from(confirmed));
        }
    }
}

#[test]
fn inbox_means_the_inbox() {
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 1, mail("a", 1));
    put(&store, m.work, 1, reply("b", 2, &["a"]));
    store.act(thread, ThreadAction::Trash);
    store.act(thread, ThreadAction::Inbox);
    assert_eq!(
        (store.counts(m.inbox), store.counts(m.work)),
        ((2, 2), (0, 0))
    );
}

#[test]
fn gmail_undo_of_trash_leaves_nothing_on_its_way_there() {
    for all_mail_first in [false, true] {
        for back in [ThreadAction::Inbox, ThreadAction::Archive] {
            let (store, m) = setup();
            let mut copies = [(m.inbox, 1), (m.archive, 101)];
            if all_mail_first {
                copies.reverse();
            }
            for (folder, uid) in copies {
                put(&store, folder, uid, mail("a", 1));
            }
            let thread = store.list(View::All)[0];
            store.act(thread, ThreadAction::Trash);
            store.act(thread, back.clone());
            assert_eq!(store.counts(m.trash), (0, 0));
            assert_eq!(store.counts(m.archive), (1, 1));
            match back {
                ThreadAction::Inbox => {
                    assert_eq!(store.counts(m.inbox), (1, 1));
                    assert!(ops(&store, m.account).is_empty());
                }
                _ => assert_eq!(ops(&store, m.account), ["move INBOX>Archive 1"]),
            }
        }
    }
}

#[test]
fn spam_leaves_sent_mail_alone() {
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 1, mail("a", 1));
    put_flagged(&store, m.sent, 7, READ, own(reply("b", 2, &["a"])));
    store.act(thread, ThreadAction::Spam);
    assert_eq!(ops(&store, m.account), ["move INBOX>Spam 1"]);
    assert_eq!(store.list(View::Spam), [thread]);
    assert_eq!(store.counts(m.sent), (0, 1));
}

#[test]
fn deleted_messages_do_not_mark_a_thread() {
    let (store, m) = setup();
    let thread = put_flagged(
        &store,
        m.trash,
        1,
        Flags {
            seen: false,
            flagged: true,
        },
        mail("a", 1),
    );
    put_flagged(&store, m.inbox, 1, READ, reply("b", 2, &["a"]));
    let summary = store.thread(thread).unwrap().thread;
    assert!(!summary.unread && !summary.starred);
    // Moving the rest to the inbox does not undelete.
    store.act(thread, ThreadAction::Archive);
    store.act(thread, ThreadAction::Inbox);
    assert_eq!(store.counts(m.trash), (1, 1));
}

#[test]
fn move_to_a_folder() {
    let (store, m) = setup();
    let other = mailbox(&store, "other@example.com");
    let thread = put(&store, m.inbox, 1, mail("a", 1));
    let wrong = store.apply(
        &[thread],
        &ThreadAction::Move {
            folder_id: other.work,
        },
    );
    assert!(matches!(wrong, Err(Error::Invalid(_))));
    assert!(matches!(
        store.apply(&[thread], &ThreadAction::Move { folder_id: 999 }),
        Err(Error::NotFound(_))
    ));
    store.act(thread, ThreadAction::Move { folder_id: m.work });
    let query = ThreadQuery {
        folder_id: Some(m.work),
        ..Default::default()
    };
    assert_eq!(ids(&store.threads(&query).unwrap()), [thread]);
    assert_eq!(ops(&store, m.account), ["move INBOX>Work 1"]);
}

#[test]
fn opposite_changes_cancel_out_before_they_are_sent() {
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 1, mail("a", 1));
    use ThreadAction::*;
    for action in [Star, Archive, Read, Unread, Inbox, Unstar] {
        store.act(thread, action);
    }
    assert!(ops(&store, m.account).is_empty());
    assert_eq!(store.count("ops"), 0);
    assert_eq!(store.list(View::Inbox), [thread]);
}

#[test]
fn opposite_changes_while_the_first_is_on_its_way() {
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 1, mail("a", 1));
    store.act(thread, ThreadAction::Star);
    let star = store.pending_ops(m.account, 0).unwrap().remove(0);
    store.act(thread, ThreadAction::Unstar);
    // The star may already be on the server, so the reverse has to follow it.
    assert_eq!(ops(&store, m.account), ["flags INBOX 1 +flagged"]);
    store.finish_op(star.id, &[]).unwrap();
    assert_eq!(ops(&store, m.account), ["flags INBOX 1 -flagged"]);
    finish_all(&store, m.account);
    assert!(ops(&store, m.account).is_empty());
    assert_eq!(store.uids(m.inbox).unwrap(), [(1, UNREAD)]);
}

#[test]
fn an_op_waits_for_the_uid() {
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 1, mail("a", 1));
    let ready = put(&store, m.archive, 50, mail("x", 1));
    store.act(thread, ThreadAction::Archive);
    let archive = store.pending_ops(m.account, 0).unwrap().remove(0);
    store.finish_op(archive.id, &[]).unwrap();

    // One message can go at once, the other has no UID yet.
    store.apply(&[thread, ready], &ThreadAction::Star).unwrap();
    assert_eq!(ops(&store, m.account), ["flags Archive 50 +flagged"]);
    finish_all(&store, m.account);
    store.act(thread, ThreadAction::Inbox);
    assert!(ops(&store, m.account).is_empty());

    // The sync finds it: adopted, not duplicated, and local changes stand.
    assert!(
        store
            .insert_messages(m.archive, &[(51, UNREAD, mail("a", 1))])
            .unwrap()
            .is_empty()
    );
    assert_eq!(store.counts(m.archive), (1, 1));
    assert_eq!(store.counts(m.inbox), (1, 1));
    assert!(store.thread(thread).unwrap().thread.starred);
    assert_eq!(
        ops(&store, m.account),
        ["flags Archive 51 +flagged", "move Archive>INBOX 51"]
    );
}

#[test]
fn the_uid_can_come_with_the_answer() {
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 1, mail("a", 1));
    let id = store.thread(thread).unwrap().messages[0].id;
    store.act(thread, ThreadAction::Archive);
    let op = store.pending_ops(m.account, 0).unwrap().remove(0);
    assert!(matches!(&op.kind, OpKind::Move { messages, .. } if *messages == [(id, 1)]));
    // Until the server confirms, the message is still listed where it was.
    assert_eq!(store.uids(m.inbox).unwrap(), [(1, UNREAD)]);
    store.finish_op(op.id, &[(id, 77)]).unwrap();
    assert!(store.uids(m.inbox).unwrap().is_empty());
    assert_eq!(store.uids(m.archive).unwrap(), [(77, UNREAD)]);
    store.finish_op(op.id, &[(id, 77)]).unwrap();
    assert_eq!(store.message(id).unwrap().folder_id, m.archive);
}

#[test]
fn giving_up_restores_the_state_of_the_server() {
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 1, mail("a", 1));
    store.act(thread, ThreadAction::Star);
    store.act(thread, ThreadAction::Read);
    store.act(thread, ThreadAction::Trash);
    let ops = store.pending_ops(m.account, 0).unwrap();
    assert_eq!(ops.len(), 2);

    // Later: not due before its time, and counted.
    store.fail_op(ops[1].id, "busy", Some(500)).unwrap();
    assert_eq!(store.pending_ops(m.account, 499).unwrap().len(), 1);
    let again = store.pending_ops(m.account, 500).unwrap();
    assert_eq!((again[1].id, again[1].attempts), (ops[1].id, 1));

    for op in ops {
        store.fail_op(op.id, "no", None).unwrap();
    }
    let summary = store.thread(thread).unwrap().thread;
    assert!(summary.unread && !summary.starred);
    assert_eq!(store.list(View::Inbox), [thread]);
    assert_eq!(
        (store.counts(m.inbox), store.counts(m.trash)),
        ((1, 1), (0, 0))
    );
    assert_eq!(store.count("ops"), 0);
}

#[test]
fn giving_up_does_not_undo_a_later_choice() {
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 1, mail("a", 1));
    store.act(thread, ThreadAction::Archive);
    let op = store.pending_ops(m.account, 0).unwrap().remove(0);
    store.act(thread, ThreadAction::Trash);
    store.fail_op(op.id, "no", None).unwrap();
    assert_eq!(store.list(View::Trash), [thread]);
    assert_eq!(ops(&store, m.account), ["move INBOX>Trash 1"]);
}

#[test]
fn sync_flags_respects_queued_changes() {
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 1, mail("a", 1));
    put(&store, m.inbox, 2, reply("b", 2, &["a"]));
    let unchanged = [(1, UNREAD), (2, UNREAD), (99, READ)];
    assert!(!store.sync_flags(m.inbox, &unchanged).unwrap());

    store.act(thread, ThreadAction::Read);
    let op = store.pending_ops(m.account, 0).unwrap().remove(0);
    // The server has not heard of it yet, but reports a new star.
    let starred = Flags {
        seen: false,
        flagged: true,
    };
    assert!(
        store
            .sync_flags(m.inbox, &[(1, starred), (2, UNREAD)])
            .unwrap()
    );
    let summary = store.thread(thread).unwrap().thread;
    assert!(!summary.unread && summary.starred);
    store.finish_op(op.id, &[]).unwrap();
    // From now on the server decides again.
    assert!(
        store
            .sync_flags(m.inbox, &[(1, UNREAD), (2, READ)])
            .unwrap()
    );
    let summary = store.thread(thread).unwrap().thread;
    assert!(summary.unread && !summary.starred);
    assert_eq!(store.counts(m.inbox), (1, 2));
    assert_eq!(store.count("ops"), 0);
}

#[test]
fn gmail_archive_leaves_one_message_in_all_mail() {
    let (store, m, thread) = gmail();
    assert_eq!(store.thread(thread).unwrap().thread.message_count, 1);
    // Read on the phone; only the inbox has been synced since.
    store.sync_flags(m.inbox, &[(1, READ)]).unwrap();
    store.act(thread, ThreadAction::Archive);
    assert_eq!(
        (store.counts(m.inbox), store.counts(m.archive)),
        ((0, 0), (0, 1))
    );
    assert_eq!(store.list(View::Archive), [thread]);
    assert_eq!(ops(&store, m.account), ["move INBOX>Archive 1"]);

    // Undo before it is confirmed, then archive again.
    store.act(thread, ThreadAction::Inbox);
    finish_all(&store, m.account);
    assert_eq!(store.list(View::Inbox), [thread]);
    finish_all(&store, m.account);
    store.act(thread, ThreadAction::Archive);
    finish_all(&store, m.account);
    finish_all(&store, m.account);
    assert_eq!(store.list(View::Archive), [thread]);
    assert_eq!(store.thread(thread).unwrap().thread.message_count, 1);
}

#[test]
fn gmail_archive_answered_with_the_uid_of_all_mail() {
    let (store, m, thread) = gmail();
    store.act(thread, ThreadAction::Archive);
    let op = store.pending_ops(m.account, 0).unwrap().remove(0);
    let OpKind::Move { messages, .. } = &op.kind else {
        panic!()
    };
    store.finish_op(op.id, &[(messages[0].0, 101)]).unwrap();
    assert_eq!(store.uids(m.archive).unwrap(), [(101, UNREAD)]);
    assert_eq!(store.counts(m.archive), (1, 1));
    assert_eq!(store.count("messages"), 1);
}

#[test]
fn gmail_archive_that_fails_returns_to_the_inbox() {
    let (store, m, thread) = gmail();
    store.act(thread, ThreadAction::Archive);
    let op = store.pending_ops(m.account, 0).unwrap().remove(0);
    store.fail_op(op.id, "no", None).unwrap();
    assert_eq!(store.list(View::Inbox), [thread]);
    assert_eq!(
        (store.counts(m.inbox), store.counts(m.archive)),
        ((1, 1), (1, 1))
    );
}

#[test]
fn gmail_trash_removes_every_copy() {
    let (store, m, thread) = gmail();
    store.act(thread, ThreadAction::Trash);
    assert!(store.list(View::All).is_empty());
    assert_eq!(store.counts(m.trash), (1, 1));
    assert_eq!(
        ops(&store, m.account),
        ["move INBOX>Trash 1", "move Archive>Trash 101"]
    );
    finish_all(&store, m.account);
    // The sync brings the UID; both halves of the move are one message.
    store
        .insert_messages(m.trash, &[(5, UNREAD, mail("a", 1))])
        .unwrap();
    assert_eq!(store.counts(m.trash), (1, 1));
    assert_eq!(store.count("messages"), 1);
}

#[test]
fn a_move_whose_answer_was_lost() {
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 1, mail("a", 1));
    store.act(thread, ThreadAction::Archive);
    let op = store.pending_ops(m.account, 0).unwrap().remove(0);
    store.fail_op(op.id, "connection lost", Some(100)).unwrap();
    // The next sync no longer sees it in the inbox, but in the archive.
    store.remove_uids(m.inbox, &[1]).unwrap();
    store
        .insert_messages(m.archive, &[(9, UNREAD, mail("a", 1))])
        .unwrap();
    assert_eq!(store.list(View::Archive), [thread]);
    assert_eq!(store.counts(m.archive), (1, 1));
    assert!(store.pending_ops(m.account, 1000).unwrap().is_empty());
}

#[test]
fn the_target_is_synced_before_the_move_is_confirmed() {
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 1, mail("a", 1));
    store.act(thread, ThreadAction::Archive);
    let op = store.pending_ops(m.account, 0).unwrap().remove(0);
    let id = match &op.kind {
        OpKind::Move { messages, .. } => messages[0].0,
        _ => panic!(),
    };
    assert!(
        store
            .insert_messages(m.archive, &[(9, UNREAD, mail("a", 1))])
            .unwrap()
            .is_empty()
    );
    assert_eq!(store.counts(m.archive), (1, 1));
    store.finish_op(op.id, &[(id, 9)]).unwrap();
    assert_eq!(store.counts(m.archive), (1, 1));
    assert_eq!(store.thread(thread).unwrap().messages.len(), 1);
}

#[test]
fn a_moved_message_deleted_elsewhere_does_not_linger() {
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 1, mail("a", 1));
    store.act(thread, ThreadAction::Archive);
    finish_all(&store, m.account);
    let state = FolderState {
        uid_next: 5,
        ..Default::default()
    };
    store.set_folder_state(m.archive, &state).unwrap();
    assert_eq!(store.counts(m.archive), (1, 1), "may still turn up");
    store
        .sql()
        .execute("UPDATE messages SET moved_at = moved_at - 100000", [])
        .unwrap();
    store.set_folder_state(m.archive, &state).unwrap();
    assert_eq!(store.counts(m.archive), (0, 0));
}

#[test]
fn unread_and_star_apply_to_the_inbox_part() {
    let (store, m) = setup();
    let thread = put_flagged(&store, m.archive, 1, READ, mail("a", 1));
    put_flagged(&store, m.sent, 2, READ, own(reply("b", 2, &["a"])));
    put_flagged(&store, m.inbox, 3, READ, reply("c", 3, &["b"]));
    store.act(thread, ThreadAction::Unread);
    store.act(thread, ThreadAction::Star);
    assert_eq!(ops(&store, m.account), ["flags INBOX 3 -seen +flagged"]);
    assert_eq!(store.list(View::Starred), [thread]);
    assert_eq!(
        (store.counts(m.inbox), store.counts(m.archive)),
        ((1, 1), (0, 1))
    );
}

#[test]
fn snooze_hides_until_it_is_time() {
    let (store, m) = setup();
    let thread = put_flagged(&store, m.inbox, 1, READ, mail("a", 1));
    let other = put(&store, m.inbox, 2, mail("b", 2));
    assert!(
        store
            .apply(&[thread], &ThreadAction::Snooze { until: 0 })
            .is_err()
    );
    store.act(thread, ThreadAction::Snooze { until: 100 });
    assert_eq!(store.list(View::Inbox), [other]);
    assert_eq!(store.list(View::Snoozed), [thread]);
    assert_eq!(store.list(View::All), [other, thread]);
    assert_eq!(store.counts(m.inbox), (1, 1));
    assert!(ops(&store, m.account).is_empty(), "snoozing is local");

    assert!(store.wake_snoozed(99).unwrap().is_empty());
    assert_eq!(store.wake_snoozed(100).unwrap(), [thread]);
    assert!(store.wake_snoozed(100).unwrap().is_empty());
    let summary = store.thread(thread).unwrap().thread;
    assert!(summary.unread && summary.snoozed_until.is_none());
    assert_eq!(store.list(View::Inbox), [other, thread]);
    assert_eq!(ops(&store, m.account), ["flags INBOX 1 -seen"]);

    store.act(thread, ThreadAction::Snooze { until: 200 });
    store.act(thread, ThreadAction::Unsnooze);
    assert_eq!(store.list(View::Inbox), [other, thread]);
    // Archiving ends the snooze, or it would come back later.
    store.act(thread, ThreadAction::Snooze { until: 200 });
    store.act(thread, ThreadAction::Archive);
    assert!(store.wake_snoozed(300).unwrap().is_empty());
}

#[test]
fn waking_brings_archived_mail_back_but_not_deleted_mail() {
    let (store, m) = setup();
    let archived = put(&store, m.archive, 1, mail("a", 1));
    let deleted = put(&store, m.trash, 1, mail("b", 2));
    store.act(archived, ThreadAction::Snooze { until: 5 });
    store.act(deleted, ThreadAction::Snooze { until: 5 });
    assert_eq!(store.wake_snoozed(5).unwrap(), [archived]);
    assert_eq!(store.list(View::Inbox), [archived]);
    assert_eq!(store.list(View::Trash), [deleted]);
}

#[test]
fn a_reply_ends_the_snooze() {
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 5, mail("a", 10));
    let state = FolderState {
        uid_next: 6,
        ..Default::default()
    };
    store.set_folder_state(m.inbox, &state).unwrap();
    let snooze = || store.act(thread, ThreadAction::Snooze { until: 100 });
    let snoozed = || store.list(View::Snoozed) == [thread];
    snooze();
    put(&store, m.inbox, 2, reply("old", 5, &["a"]));
    assert!(snoozed(), "backfill is no reply");
    put(&store, m.archive, 1, mail("a", 10));
    assert!(snoozed(), "nor is another copy");
    put(&store, m.sent, 1, own(reply("mine", 11, &["a"])));
    assert!(snoozed(), "nor what the user wrote");
    put(&store, m.inbox, 6, reply("slow clock", 3, &["a"]));
    assert!(!snoozed(), "new by its UID although the date is old");
    snooze();
    put(&store, m.inbox, 7, reply("new", 12, &["a"]));
    assert!(!snoozed());
    assert_eq!(store.list(View::Inbox), [thread]);
}

#[test]
fn taking_back_does_not_revive_a_copy_that_is_leaving() {
    let (store, m) = setup();
    let thread = put(&store, m.trash, 1, mail("a", 1));
    store.act(thread, ThreadAction::Move { folder_id: m.work });
    let op = store.pending_ops(m.account, 0).unwrap().remove(0);
    // Carried out, but the answer was lost; the sync of the target is first.
    store.fail_op(op.id, "lost", Some(100)).unwrap();
    store
        .insert_messages(m.work, &[(7, UNREAD, mail("a", 1))])
        .unwrap();
    store.act(thread, ThreadAction::Trash);
    store.act(thread, ThreadAction::Inbox);
    assert_eq!(
        (
            store.counts(m.trash),
            store.counts(m.work),
            store.counts(m.inbox)
        ),
        ((0, 0), (0, 0), (1, 1))
    );
    store.finish_op(op.id, &[]).unwrap();
    assert_eq!(ops(&store, m.account), ["move Work>INBOX 7"]);
    assert_eq!(store.count("messages"), 1);
}

#[test]
fn a_changed_mind_survives_a_lost_answer() {
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 1, mail("a", 1));
    store.act(thread, ThreadAction::Archive);
    let op = store.pending_ops(m.account, 0).unwrap().remove(0);
    store.fail_op(op.id, "lost", Some(100)).unwrap();
    store.act(thread, ThreadAction::Star);
    store.act(thread, ThreadAction::Trash);
    assert!(
        store
            .insert_messages(m.archive, &[(7, UNREAD, mail("a", 1))])
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        (store.counts(m.archive), store.counts(m.trash)),
        ((0, 0), (1, 1))
    );
    store.remove_uids(m.inbox, &[1]).unwrap();
    assert_eq!(
        ops(&store, m.account),
        ["flags Archive 7 +flagged", "move Archive>Trash 7"]
    );
    assert_eq!(store.count("messages"), 1);
}
