//! Drafts, the outbox and claiming what is due.

use opentelex_core::models::*;
use opentelex_core::{Error, MailAccess};

use crate::support::*;

fn draft(m: &Mailbox) -> Draft {
    Draft {
        account_id: m.account,
        to: vec![person("Ann", "ann@example.org")],
        subject: "Hello".into(),
        body: "Text".into(),
        ..Default::default()
    }
}

fn invalid<T>(result: opentelex_core::Result<T>) -> bool {
    matches!(result, Err(Error::Invalid(_)))
}

#[test]
fn saving() {
    let (store, m) = setup();
    let full = Draft {
        cc: vec![person("", "c@example.org")],
        bcc: vec![person("", "b@example.org")],
        attachments: vec!["/tmp/a file.pdf".into()],
        ..draft(&m)
    };
    let saved = store.save_draft(&full).unwrap();
    assert!(saved.id > 0 && saved.updated_at > 0);
    assert_eq!(
        (&saved.cc, &saved.bcc, &saved.attachments),
        (&full.cc, &full.bcc, &full.attachments)
    );
    let changed = store
        .save_draft(&Draft {
            body: "More".into(),
            ..saved.clone()
        })
        .unwrap();
    assert_eq!((changed.id, changed.body.as_str()), (saved.id, "More"));
    assert_eq!(store.draft(saved.id).unwrap().body, "More");
    assert_eq!(store.drafts().unwrap().len(), 1);

    store.delete_draft(saved.id).unwrap();
    assert!(matches!(store.draft(saved.id), Err(Error::NotFound(_))));
    // An autosave that comes late must not bring it back.
    assert!(matches!(
        store.save_draft(&changed),
        Err(Error::NotFound(_))
    ));
    assert!(matches!(
        store.save_draft(&Draft {
            account_id: 999,
            ..draft(&m)
        }),
        Err(Error::NotFound(_))
    ));
}

#[test]
fn a_draft_changed_by_another_process_is_not_overwritten() {
    let (store, m) = setup();
    let other = store.again();
    let mine = store.save_draft(&draft(&m)).unwrap();
    // Within the same second, too.
    let theirs = other
        .save_draft(&Draft {
            body: "Theirs".into(),
            ..other.draft(mine.id).unwrap()
        })
        .unwrap();
    assert!(theirs.updated_at > mine.updated_at);
    assert!(invalid(store.save_draft(&Draft {
        body: "Mine".into(),
        ..mine.clone()
    })));
    assert_eq!(store.draft(mine.id).unwrap().body, "Theirs");
    // Having seen their version, or on purpose, it can be replaced.
    let kept = Draft {
        body: "Mine".into(),
        updated_at: theirs.updated_at,
        ..mine.clone()
    };
    store.save_draft(&kept).unwrap();
    store
        .save_draft(&Draft {
            body: "Forced".into(),
            updated_at: 0,
            ..mine
        })
        .unwrap();
    assert_eq!(other.draft(kept.id).unwrap().body, "Forced");
}

#[test]
fn of_many_writers_with_the_same_version_one_wins() {
    let (store, m) = setup();
    let base = store.save_draft(&draft(&m)).unwrap();
    let won: usize = std::thread::scope(|scope| {
        let tasks: Vec<_> = (0..8)
            .map(|i| {
                let (base, store) = (&base, store.again());
                scope.spawn(move || {
                    store
                        .save_draft(&Draft {
                            body: i.to_string(),
                            ..base.clone()
                        })
                        .is_ok() as usize
                })
            })
            .collect();
        tasks.into_iter().map(|t| t.join().unwrap()).sum()
    });
    assert_eq!(won, 1);
}

#[test]
fn a_reply_finds_its_parent_again() {
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 1, reply("p", 1, &["root"]));
    let parent = store.thread(thread).unwrap().messages[0].id;
    assert_eq!(store.references(parent).unwrap(), ["root"]);
    let saved = store
        .save_draft(&Draft {
            in_reply_to: Some(parent),
            ..draft(&m)
        })
        .unwrap();
    assert_eq!(saved.in_reply_to, Some(parent));
    // Archived on another device: the row is replaced.
    store.remove_uids(m.inbox, &[1]).unwrap();
    assert_eq!(store.draft(saved.id).unwrap().in_reply_to, None);
    let saved = store.save_draft(&saved).unwrap();
    put(&store, m.archive, 1, reply("p", 1, &["root"]));
    let now = store.draft(saved.id).unwrap().in_reply_to.unwrap();
    assert_ne!(now, parent);
    assert_eq!(store.message(now).unwrap().message_id, "p");
}

#[test]
fn queueing_freezes_the_draft() {
    let (store, m) = setup();
    assert!(invalid(
        store
            .save_draft(&Draft {
                to: vec![],
                ..draft(&m)
            })
            .and_then(|d| store.queue_send(d.id, 1))
    ));
    assert!(matches!(store.queue_send(999, 1), Err(Error::NotFound(_))));

    let saved = store.save_draft(&draft(&m)).unwrap();
    let item = store.queue_send(saved.id, 100).unwrap();
    assert_eq!(
        (item.draft.id, item.send_at, item.attempts),
        (saved.id, 100, 0)
    );
    assert!(store.drafts().unwrap().iter().all(|d| d.id != saved.id));
    assert_eq!(store.outbox().unwrap().len(), 1);
    // What was approved is what goes out.
    assert!(invalid(store.save_draft(&saved)));
    assert!(invalid(store.delete_draft(saved.id)));
    // Not even to an earlier time.
    assert!(invalid(store.queue_send(saved.id, 50)));
    assert_eq!(store.outbox().unwrap()[0].send_at, 100);

    let back = store.cancel_send(item.id).unwrap();
    assert_eq!((back.id, back.body.as_str()), (saved.id, "Text"));
    assert!(store.outbox().unwrap().is_empty());
    assert!(matches!(
        store.cancel_send(item.id),
        Err(Error::NotFound(_))
    ));
    store.save_draft(&back).unwrap();
}

#[test]
fn sending() {
    let (store, m) = setup();
    let saved = store.save_draft(&draft(&m)).unwrap();
    let item = store.queue_send(saved.id, 100).unwrap();
    assert!(store.claim_sends(99).unwrap().is_empty());
    assert_eq!(store.claim_sends(100).unwrap()[0].id, item.id);
    assert!(store.claim_sends(101).unwrap().is_empty());
    assert!(invalid(store.cancel_send(item.id)));
    assert!(invalid(store.save_draft(&saved)));
    assert!(invalid(store.queue_send(saved.id, 200)));

    store.fail_send(item.id, "offline", Some(500)).unwrap();
    let waiting = &store.outbox().unwrap()[0];
    assert_eq!((waiting.attempts, waiting.send_at), (1, 500));
    assert_eq!(waiting.last_error.as_deref(), Some("offline"));
    assert!(store.claim_sends(499).unwrap().is_empty());
    assert_eq!(store.claim_sends(500).unwrap().len(), 1);

    // Refused for good: stays until the user does something.
    store.fail_send(item.id, "refused", None).unwrap();
    assert!(store.claim_sends(i64::MAX).unwrap().is_empty());
    assert!(invalid(store.queue_send(saved.id, 600)));
    store.cancel_send(item.id).unwrap();
    let item = store.queue_send(saved.id, 600).unwrap();
    assert_eq!((item.attempts, item.last_error.as_deref()), (0, None));
    assert_eq!(store.claim_sends(600).unwrap().len(), 1);
    store.finish_send(item.id).unwrap();
    assert!(store.outbox().unwrap().is_empty());
    assert!(matches!(store.draft(saved.id), Err(Error::NotFound(_))));
    store.finish_send(item.id).unwrap();
}

#[test]
fn a_live_claim_of_another_instance_is_left_alone() {
    let (store, m) = setup();
    let other = store.again();
    let id = store.save_draft(&draft(&m)).unwrap().id;
    let item = store.queue_send(id, 1).unwrap();
    assert_eq!(store.claim_sends(1000).unwrap().len(), 1);
    assert!(other.claim_sends(1001).unwrap().is_empty());
    assert!(invalid(other.cancel_send(item.id)));
    assert_eq!(other.outbox().unwrap()[0].last_error, None);
    // Nobody sends for that long, whether or not the process is there.
    assert!(other.claim_sends(1000 + 3600).unwrap().is_empty());
    assert!(
        other.outbox().unwrap()[0]
            .last_error
            .as_deref()
            .unwrap()
            .contains("interrupted")
    );
    assert!(store.claim_sends(1000 + 3601).unwrap().is_empty());
}

#[test]
fn a_claim_dies_with_its_store() {
    let (store, m) = setup();
    let id = store.save_draft(&draft(&m)).unwrap().id;
    store.queue_send(id, 1).unwrap();
    let crashed = store.again();
    assert_eq!(crashed.claim_sends(1000).unwrap().len(), 1);
    drop(crashed);
    assert!(store.claim_sends(1001).unwrap().is_empty());
    let item = &store.outbox().unwrap()[0];
    assert!(item.last_error.as_deref().unwrap().contains("interrupted"));
    assert!(
        store.claim_sends(i64::MAX).unwrap().is_empty(),
        "never sent again by itself"
    );
    store.cancel_send(item.id).unwrap();
}

#[test]
fn mail_that_may_have_gone_out_is_not_queued_again() {
    let (store, m) = setup();
    let id = store.save_draft(&draft(&m)).unwrap().id;
    let item = store.queue_send(id, 1).unwrap();
    store.claim_sends(1000).unwrap();
    store.claim_sends(1000 + 3600).unwrap();
    assert!(store.outbox().unwrap()[0].last_error.is_some());
    assert!(invalid(store.queue_send(id, 5000)));
    assert!(store.claim_sends(i64::MAX).unwrap().is_empty());
    // Only once the user has taken it back.
    store.cancel_send(item.id).unwrap();
    store.queue_send(id, 5000).unwrap();
}

#[test]
fn a_claim_is_renewed_only_while_it_holds() {
    let (store, m) = setup();
    let other = store.again();
    let id = store.save_draft(&draft(&m)).unwrap().id;
    let item = store.queue_send(id, 1).unwrap();
    assert!(!store.renew_claim(item.id).unwrap(), "not claimed yet");
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs() as i64;
    store.claim_sends(now - 1700).unwrap();
    assert!(
        !other.renew_claim(item.id).unwrap(),
        "the claim of somebody else"
    );
    // Long in line, but refreshed in time.
    assert!(store.renew_claim(item.id).unwrap());
    other.claim_sends(now + 1000).unwrap();
    assert!(store.renew_claim(item.id).unwrap());

    // Too late: given up on, taken back and queued anew by the user.
    other.claim_sends(now + 7200).unwrap();
    assert!(!store.renew_claim(item.id).unwrap());
    store.cancel_send(item.id).unwrap();
    assert!(!store.renew_claim(item.id).unwrap());
    let again = store.queue_send(id, 1).unwrap();
    store.claim_sends(now).unwrap();
    assert!(
        !store.renew_claim(item.id).unwrap(),
        "the old task must not send"
    );
    assert!(store.renew_claim(again.id).unwrap());
}
