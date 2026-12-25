//! Drafts and their copies on the server.

use opentelex_core::models::*;
use opentelex_core::store::*;
use opentelex_core::{Error, MailAccess};

use crate::support::*;

const FAR: i64 = i64::MAX / 2;

fn setup() -> (TestStore, Mailbox, i64) {
    let (store, m) = crate::support::setup();
    let folder = store
        .upsert_folder(m.account, "Drafts", "Drafts", FolderRole::Drafts)
        .unwrap();
    (store, m, folder.id)
}

fn now() -> i64 {
    std::time::UNIX_EPOCH.elapsed().unwrap().as_secs() as i64
}

fn written(id: &str, text: &str) -> ParsedDraft {
    ParsedDraft {
        message: ParsedMessage {
            text: text.into(),
            ..own(mail(id, 1000))
        },
        bcc: vec![person("", "hidden@example.org")],
        key: None,
        formatted: false,
    }
}

fn keyed(id: &str, text: &str, key: &str) -> ParsedDraft {
    ParsedDraft {
        key: Some(key.into()),
        ..written(id, text)
    }
}

fn receive(store: &Store, folder: i64, uid: u32, draft: &ParsedDraft) -> Received {
    store
        .receive_draft(folder, uid, draft.message.text.as_bytes(), draft, &[])
        .unwrap()
}

fn texts(store: &Store) -> Vec<String> {
    let mut all: Vec<_> = store
        .drafts()
        .unwrap()
        .into_iter()
        .map(|d| d.body)
        .collect();
    all.sort();
    all
}

fn new(store: &Store, account: i64, text: &str) -> Draft {
    let draft = Draft {
        account_id: account,
        subject: "Hello".into(),
        body: text.into(),
        ..Default::default()
    };
    store.save_draft(&draft).unwrap()
}

fn edit(store: &Store, draft: &Draft, text: &str) -> Draft {
    let draft = Draft {
        body: text.into(),
        ..draft.clone()
    };
    store.save_draft(&draft).unwrap()
}

/// Uploads the draft as the engine does and returns the key it carries.
fn upload(store: &Store, folder: i64, uid: u32, id: i64) -> String {
    let up = store.draft_upload(id).unwrap();
    let copy = store
        .start_upload(&up.draft, &format!("up{uid}"), 10, now())
        .unwrap()
        .unwrap();
    store.confirm_upload(copy, folder, uid).unwrap();
    up.key
}

fn stale(store: &Store, folder: i64) -> Vec<u32> {
    let all = store.stale_drafts(folder, FAR).unwrap();
    all.into_iter().map(|c| c.uid).collect()
}

fn due(store: &Store, account: i64, at: i64) -> usize {
    store.drafts_to_upload(account, at).unwrap().len()
}

#[test]
fn uploaded_after_fifteen_quiet_seconds_or_when_closed() {
    let (store, m, folder) = setup();
    let before = now();
    let first = new(&store, m.account, "One");
    assert_eq!(due(&store, m.account, before + 15), 0);
    assert_eq!(due(&store, m.account, now() + 16), 1);
    let next = store.draft_work(m.account, now()).unwrap().0.unwrap();
    assert!(
        (before + 16..=now() + 16).contains(&next),
        "{}",
        next - before
    );

    // Saved again as it is: its editor was closed.
    let closed = store.save_draft(&first).unwrap();
    assert_eq!(closed.updated_at, first.updated_at);
    assert_eq!(due(&store, m.account, now()), 1);
    // Further changes wait again.
    let second = edit(&store, &closed, "Two");
    assert!(second.updated_at > first.updated_at);
    assert_eq!(due(&store, m.account, before + 15), 0);

    upload(&store, folder, 1, second.id);
    assert_eq!(store.draft_work(m.account, FAR).unwrap(), (None, None));
    // An open editor goes on from the version it knows.
    let after = store.draft(second.id).unwrap();
    assert_eq!(after.updated_at, second.updated_at);
    store.save_draft(&second).unwrap();
    assert_eq!(due(&store, m.account, FAR), 0, "nothing to upload");
    edit(&store, &second, "Three");
    assert_eq!(due(&store, m.account, FAR), 1);
}

#[test]
fn empty_and_queued_drafts_stay_here() {
    let (store, m, _) = setup();
    let empty = store
        .save_draft(&Draft {
            account_id: m.account,
            body: " \n\t".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(store.draft_work(m.account, FAR).unwrap().0, None);
    assert_eq!(due(&store, m.account, FAR), 0);
    let draft = store
        .save_draft(&Draft {
            to: vec![person("", "ann@example.org")],
            ..empty
        })
        .unwrap();
    assert_eq!(due(&store, m.account, FAR), 1);
    let item = store.queue_send(draft.id, 5).unwrap();
    assert_eq!(due(&store, m.account, FAR), 0);
    // Queued between reading and uploading it.
    assert_eq!(store.start_upload(&draft, "x", 1, now()).unwrap(), None);
    store.cancel_send(item.id).unwrap();
    assert_eq!(due(&store, m.account, FAR), 1);
    // Likewise when it was changed in between.
    edit(&store, &draft, "More");
    assert_eq!(store.start_upload(&draft, "x", 1, now()).unwrap(), None);
}

#[test]
fn a_newer_upload_replaces_the_older_copy() {
    let (store, m, folder) = setup();
    let draft = new(&store, m.account, "One");
    upload(&store, folder, 1, draft.id);
    let draft = edit(&store, &draft, "Two");
    let copy = store
        .start_upload(&draft, "<second>", 10, now())
        .unwrap()
        .unwrap();
    assert!(stale(&store, folder).is_empty(), "not confirmed yet");
    // Changed while it was on its way.
    let draft = edit(&store, &draft, "Three");
    store.confirm_upload(copy, folder, 2).unwrap();
    assert_eq!(stale(&store, folder), [1]);
    assert_eq!(due(&store, m.account, FAR), 1);
    upload(&store, folder, 3, draft.id);
    assert_eq!(stale(&store, folder), [1, 2]);
    let copies = store.stale_drafts(folder, 0).unwrap();
    store.drafts_removed(&copies[..1], None).unwrap();
    store.drafts_removed(&copies[1..], Some(500)).unwrap();
    assert_eq!(store.draft_work(m.account, 0).unwrap(), (None, Some(500)));
    assert!(store.stale_drafts(folder, 499).unwrap().is_empty());
    assert_eq!(store.stale_drafts(folder, 500).unwrap().len(), 1);
}

#[test]
fn an_upload_without_an_answer_is_recognised_later() {
    let (store, m, folder) = setup();
    let draft = new(&store, m.account, "One");
    upload(&store, folder, 1, draft.id);
    let draft = edit(&store, &draft, "Two");
    store.start_upload(&draft, "lost", 10, now()).unwrap();
    // It is not there, so it is uploaded again after a while.
    assert!(!store.settle_drafts(folder, &[1], &[]).unwrap());
    assert_eq!(
        (due(&store, m.account, now()), due(&store, m.account, FAR)),
        (0, 1)
    );
    // Then it does turn up.
    assert!(store.recognise_draft(folder, 2, "<lost>", 999).unwrap());
    assert_eq!(due(&store, m.account, FAR), 0);
    assert_eq!(stale(&store, folder), [1]);
    assert_eq!(texts(&store), ["Two"]);

    // The same after the draft was deleted, sent or uploaded anew.
    let draft = edit(&store, &draft, "Three");
    store.start_upload(&draft, "lost3", 10, now()).unwrap();
    let up = upload(&store, folder, 4, draft.id);
    assert_eq!(up.len(), 32);
    assert!(store.recognise_draft(folder, 5, "lost3", 10).unwrap());
    assert_eq!(stale(&store, folder), [1, 2, 5]);
    let draft = edit(&store, &draft, "Four");
    store.start_upload(&draft, "lost4", 10, now()).unwrap();
    store.delete_draft(draft.id).unwrap();
    store.settle_drafts(folder, &[1, 2, 4, 5], &[]).unwrap();
    assert!(store.recognise_draft(folder, 6, "lost4", 10).unwrap());
    assert_eq!(stale(&store, folder), [1, 2, 4, 5, 6]);
    assert!(texts(&store).is_empty());
}

#[test]
fn drafts_from_elsewhere_become_drafts_here() {
    let (store, m, folder) = setup();
    let thread = put(&store, m.inbox, 1, mail("question", 5));
    let parent = store.thread(thread).unwrap().messages[0].id;
    let mut there = written("d1", "Written elsewhere");
    there.message.in_reply_to = Some("question".into());
    there.message.attachments = vec![ParsedAttachment {
        filename: "plan.txt".into(),
        mime_type: "text/plain".into(),
        data: b"the plan".to_vec(),
        ..Default::default()
    }];
    assert_eq!(receive(&store, folder, 7, &there), Received::Changed);
    assert_eq!(receive(&store, folder, 7, &there), Received::Noted);
    let draft = &store.drafts().unwrap()[0];
    assert_eq!(
        (
            draft.subject.as_str(),
            draft.body.as_str(),
            draft.updated_at
        ),
        ("Subject d1", "Written elsewhere", 1000)
    );
    assert_eq!(draft.to[0].email, "ann@example.org");
    assert_eq!(draft.bcc[0].email, "hidden@example.org");
    assert_eq!(
        (draft.in_reply_to, draft.thread_id),
        (Some(parent), Some(thread))
    );
    assert_eq!(std::fs::read(&draft.attachments[0]).unwrap(), b"the plan");
    assert!(draft.attachments[0].ends_with("/plan.txt"));
    assert_eq!(store.draft_work(m.account, FAR).unwrap(), (None, None));
    // Opening and closing it changes nothing.
    assert_eq!(store.save_draft(draft).unwrap().updated_at, 1000);
    assert_eq!(due(&store, m.account, FAR), 0);
    // It is no mail.
    assert_eq!(store.counts(folder), (0, 0));
    assert_eq!(store.thread(thread).unwrap().messages.len(), 1);
    assert_eq!(store.find("elsewhere"), [0i64; 0]);

    // Deleted elsewhere.
    assert!(store.settle_drafts(folder, &[], &[]).unwrap());
    assert!(store.drafts().unwrap().is_empty());
}

#[test]
fn a_reply_keeps_its_parent_while_that_is_not_here() {
    let (store, m, folder) = setup();
    let mut there = written("d1", "Yes");
    there.message.in_reply_to = Some("question".into());
    receive(&store, folder, 1, &there);
    let draft = store.drafts().unwrap().remove(0);
    assert_eq!((draft.in_reply_to, draft.thread_id), (None, None));
    let thread = put(&store, m.inbox, 1, mail("question", 5));
    // The editor does not know that the parent has arrived.
    assert_eq!(
        store.save_draft(&draft).unwrap().updated_at,
        draft.updated_at
    );
    let draft = edit(&store, &draft, "Yes!");
    assert_eq!(draft.thread_id, Some(thread));
    let up = store.draft_upload(draft.id).unwrap();
    assert_eq!(up.reply_message.as_deref(), Some("question"));
}

#[test]
fn a_newer_copy_updates_the_draft_in_place() {
    let (store, m, folder) = setup();
    let draft = new(&store, m.account, "One");
    let key = upload(&store, folder, 1, draft.id);
    let mut there = keyed("elsewhere", "One, and more", &key);
    there.message.attachments = vec![ParsedAttachment {
        filename: "a.txt".into(),
        data: b"a".to_vec(),
        ..Default::default()
    }];
    assert_eq!(receive(&store, folder, 2, &there), Received::Changed);
    let updated = store.draft(draft.id).unwrap();
    assert_eq!(updated.body, "One, and more");
    assert!(updated.updated_at > draft.updated_at);
    assert_eq!(stale(&store, folder), [1]);
    assert!(!store.settle_drafts(folder, &[1, 2], &[]).unwrap());
    // The other program saves it again without a change.
    there.message.message_id = "again".into();
    assert_eq!(receive(&store, folder, 3, &there), Received::Noted);
    let same = store.draft(draft.id).unwrap();
    assert_eq!(same.updated_at, updated.updated_at);
    assert_eq!(same.attachments, updated.attachments);
    // The editor still has the old one open.
    assert!(matches!(
        store.save_draft(&Draft {
            body: "Mine".into(),
            ..draft
        }),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn programs_that_keep_the_message_id_update_it_too() {
    let (store, _, folder) = setup();
    receive(&store, folder, 1, &written("d1", "One"));
    let id = store.drafts().unwrap()[0].id;
    let two = written("d1", "Two");
    let raw = two.message.text.as_bytes();
    assert_eq!(
        store.receive_draft(folder, 2, raw, &two, &[1]).unwrap(),
        Received::Changed
    );
    assert_eq!(store.draft(id).unwrap().body, "Two");
    // While the first one is still there it is another draft.
    receive(&store, folder, 3, &written("d1", "Three"));
    assert_eq!(texts(&store), ["Three", "Two"]);
}

#[test]
fn a_conflict_keeps_both() {
    let (store, m, folder) = setup();
    let draft = new(&store, m.account, "One");
    let key = upload(&store, folder, 1, draft.id);
    let mine = edit(&store, &draft, "Mine");
    // Also on its way, without an answer.
    store.start_upload(&mine, "lost", 10, now()).unwrap();
    assert_eq!(
        receive(&store, folder, 2, &keyed("other", "Theirs", &key)),
        Received::Changed
    );
    assert_eq!(store.draft(draft.id).unwrap().body, "Theirs");
    assert_eq!(texts(&store), ["Mine", "Theirs"]);
    // The text from here goes up as a draft of its own.
    let ids = store.drafts_to_upload(m.account, now()).unwrap();
    assert_eq!(ids.len(), 1);
    let up = store.draft_upload(ids[0]).unwrap();
    assert_eq!(up.draft.body, "Mine");
    assert_ne!(up.key, key);
    // The late upload carries the wrong key and is replaced as well.
    assert!(store.recognise_draft(folder, 3, "lost", 10).unwrap());
    assert_eq!(due(&store, m.account, FAR), 1);
    upload(&store, folder, 4, ids[0]);
    assert_eq!(stale(&store, folder), [1, 3]);
}

#[test]
fn the_same_change_on_both_sides_is_no_conflict() {
    let (store, m, folder) = setup();
    receive(&store, folder, 1, &keyed("a", "One", &"a".repeat(32)));
    let draft = store.drafts().unwrap().remove(0);
    let mut two = keyed("b", "Two", &"a".repeat(32));
    two.message.subject = draft.subject.clone();
    edit(&store, &draft, "Two\n");
    assert_eq!(receive(&store, folder, 2, &two), Received::Noted);
    assert_eq!(store.drafts().unwrap().len(), 1);
    assert_eq!(due(&store, m.account, FAR), 0);
}

#[test]
fn deletions_on_either_side() {
    let (store, m, folder) = setup();
    let draft = new(&store, m.account, "One");
    upload(&store, folder, 1, draft.id);
    // Gone there, but changed here in the meantime.
    let draft = edit(&store, &draft, "Two");
    assert!(!store.settle_drafts(folder, &[], &[]).unwrap());
    assert_eq!(due(&store, m.account, FAR), 1);
    upload(&store, folder, 2, draft.id);
    // Queued here: what the user approved stays, and goes up again if taken back.
    let to = vec![person("", "ann@example.org")];
    let draft = store.save_draft(&Draft { to, ..draft }).unwrap();
    upload(&store, folder, 3, draft.id);
    let item = store.queue_send(draft.id, 5).unwrap();
    store.settle_drafts(folder, &[], &[]).unwrap();
    assert_eq!(store.outbox().unwrap().len(), 1);
    store.cancel_send(item.id).unwrap();
    assert_eq!(due(&store, m.account, FAR), 1);
    upload(&store, folder, 4, draft.id);
    // Deleted here.
    store.delete_draft(draft.id).unwrap();
    assert_eq!(stale(&store, folder), [4]);
    assert_eq!(store.draft_work(m.account, now()).unwrap().1, Some(0));
    assert_eq!(
        store.draft_uids(folder).unwrap(),
        [4],
        "not downloaded again"
    );
    store.settle_drafts(folder, &[], &[]).unwrap();
    assert_eq!(store.count("draft_copies"), 0);
}

#[test]
fn a_queued_draft_is_left_alone() {
    let (store, _, folder) = setup();
    let key = "b".repeat(32);
    receive(&store, folder, 1, &keyed("a", "Approved", &key));
    let draft = store.drafts().unwrap().remove(0);
    let item = store.queue_send(draft.id, 5).unwrap();
    let newer = keyed("b", "Changed", &key);
    assert_eq!(receive(&store, folder, 2, &newer), Received::Busy);
    assert_eq!(store.outbox().unwrap()[0].draft.body, "Approved");
    store.claim_sends(10).unwrap();
    assert_eq!(receive(&store, folder, 2, &newer), Received::Busy);
    store.finish_send(item.id).unwrap();
    assert_eq!(stale(&store, folder), [1]);
    // Text that was not sent is still a draft.
    receive(&store, folder, 2, &newer);
    assert_eq!(texts(&store), ["Changed"]);
}

#[test]
fn two_copies_with_one_key() {
    let (store, m, folder) = setup();
    let key = "c".repeat(32);
    // Left by a crash of another installation: the newest wins.
    receive(&store, folder, 9, &keyed("new", "New", &key));
    assert_eq!(
        receive(&store, folder, 8, &keyed("old", "Old", &key)),
        Received::Noted
    );
    assert_eq!(texts(&store), ["New"]);
    assert_eq!(stale(&store, folder), [8]);
    // Written elsewhere while the newer one was uploaded from here: no text is lost.
    let draft = store.drafts().unwrap().remove(0);
    let draft = edit(&store, &draft, "Newer");
    upload(&store, folder, 12, draft.id);
    let other = keyed("other", "Other", &key);
    assert_eq!(receive(&store, folder, 11, &other), Received::Changed);
    assert_eq!(texts(&store), ["Newer", "Other"]);
    assert_eq!(stale(&store, folder), [8, 9]);
    assert_eq!(store.drafts_to_upload(m.account, FAR).unwrap(), [0i64; 0]);
}

#[test]
fn a_rebuilt_folder_neither_duplicates_nor_deletes() {
    let (store, m, folder) = setup();
    let own = new(&store, m.account, "Own");
    upload(&store, folder, 1, own.id);
    receive(&store, folder, 2, &written("d2", "Theirs"));
    receive(&store, folder, 3, &written("d3", "Not carried over"));
    receive(&store, folder, 4, &written("d4", "To delete"));
    let all = store.drafts().unwrap();
    let find = |text: &str| all.iter().find(|d| d.body == text).unwrap().id;
    store.delete_draft(find("To delete")).unwrap();

    store.reset_folder(folder).unwrap();
    assert!(store.draft_uids(folder).unwrap().is_empty());
    assert!(stale(&store, folder).is_empty(), "the old UIDs are void");
    assert!(store.recognise_draft(folder, 1, "d2", 6).unwrap());
    assert!(store.recognise_draft(folder, 2, "d4", 9).unwrap());
    assert!(store.recognise_draft(folder, 3, "up1", 10).unwrap());
    // A changed one is not taken for the old one.
    assert!(!store.recognise_draft(folder, 4, "d3", 99).unwrap());
    store.settle_drafts(folder, &[1, 2, 3], &[]).unwrap();
    assert_eq!(texts(&store), ["Not carried over", "Own", "Theirs"]);
    assert_eq!(stale(&store, folder), [2]);
    // It is uploaded again rather than deleted.
    assert_eq!(
        store.drafts_to_upload(m.account, FAR).unwrap(),
        [find("Not carried over")]
    );

    // Renamed on the server: the same drafts turn up in a new folder.
    store.retain_folders(m.account, &["INBOX".into()]).unwrap();
    let new = store
        .upsert_folder(m.account, "Entwürfe", "Entwürfe", FolderRole::Drafts)
        .unwrap()
        .id;
    assert_eq!(
        receive(&store, new, 1, &written("d2", "Theirs")),
        Received::Noted
    );
    assert_eq!(store.drafts().unwrap().len(), 3);
}

#[test]
fn formatting_lasts_until_the_text_changes() {
    let (store, m, folder) = setup();
    let there = ParsedDraft {
        formatted: true,
        ..written("d1", "Bold")
    };
    receive(&store, folder, 1, &there);
    let draft = store.drafts().unwrap().remove(0);
    assert!(draft.formatted);
    let original = store.draft_upload(draft.id).unwrap().original.unwrap();
    assert_eq!(std::fs::read(&original).unwrap(), b"Bold");
    // Only the headers.
    let head = store
        .save_draft(&Draft {
            subject: "Other".into(),
            formatted: false,
            ..draft
        })
        .unwrap();
    assert!(head.formatted);
    assert!(store.draft_upload(head.id).unwrap().original.is_some());
    assert_eq!(due(&store, m.account, FAR), 1);
    let text = edit(&store, &head, "Plain");
    assert!(!text.formatted);
    assert!(store.draft_upload(text.id).unwrap().original.is_none());
    assert!(!original.exists(), "the original is no longer needed");
    // Not something an editor can claim.
    let made = store
        .save_draft(&Draft {
            id: 0,
            formatted: true,
            ..text
        })
        .unwrap();
    assert!(!made.formatted);

    receive(
        &store,
        folder,
        2,
        &ParsedDraft {
            formatted: true,
            ..written("d2", "x")
        },
    );
    let original = store
        .drafts()
        .unwrap()
        .iter()
        .find_map(|d| store.draft_upload(d.id).unwrap().original)
        .unwrap();
    assert!(original.exists());
    store.settle_drafts(folder, &[1], &[]).unwrap();
    assert!(!original.exists(), "deleted along with the draft");
}

#[test]
fn moving_a_draft_to_another_account() {
    let (store, m, folder) = setup();
    let work = mailbox(&store, "work@example.com");
    let there = store
        .upsert_folder(work.account, "Drafts", "Drafts", FolderRole::Drafts)
        .unwrap()
        .id;
    let draft = new(&store, m.account, "One");
    upload(&store, folder, 1, draft.id);
    let draft = store
        .save_draft(&Draft {
            account_id: work.account,
            ..draft
        })
        .unwrap();
    assert!(
        stale(&store, folder).is_empty(),
        "the only copy stays for now"
    );
    assert_eq!(
        (due(&store, m.account, FAR), due(&store, work.account, FAR)),
        (0, 1)
    );
    upload(&store, there, 1, draft.id);
    assert_eq!(stale(&store, folder), [1]);
    assert_eq!(store.draft_work(m.account, 0).unwrap().1, Some(0));
    store.settle_drafts(folder, &[], &[]).unwrap();
    assert_eq!(store.drafts().unwrap().len(), 1);
}

#[test]
fn limits_and_messages_left_alone() {
    let (store, m, folder) = setup();
    for uid in 1..=200 {
        let draft = written(&format!("d{uid}"), "x");
        assert_eq!(receive(&store, folder, uid, &draft), Received::Changed);
    }
    let one_more = written("d201", "y");
    assert_eq!(receive(&store, folder, 201, &one_more), Received::Full);
    assert_eq!(store.count("draft_copies"), 200, "it was not touched");
    // Own drafts can still be written.
    let own = new(&store, m.account, "Own");
    let key = upload(&store, folder, 300, own.id);
    // A newer copy that is too large to take in does not delete the draft.
    let uids: Vec<u32> = (1..=200).collect();
    assert!(!store.settle_drafts(folder, &uids, &[key]).unwrap());
    assert_eq!(store.draft(own.id).unwrap().body, "Own");
}

#[test]
fn drafts_never_count_as_mail() {
    let (store, m, folder) = setup();
    assert!(matches!(
        store.insert_messages(folder, &[(1, UNREAD, mail("x", 1))]),
        Err(Error::Invalid(_))
    ));
    let thread = put(&store, m.inbox, 1, mail("a", 1));
    assert!(matches!(
        store.apply(&[thread], &ThreadAction::Move { folder_id: folder }),
        Err(Error::Invalid(_))
    ));
    // A folder that turns out to be the one for drafts is read again as such.
    put(&store, m.work, 1, mail("b", 2));
    let state = FolderState {
        uid_validity: 5,
        backfill_done: true,
        ..Default::default()
    };
    store.set_folder_state(m.work, &state).unwrap();
    store
        .upsert_folder(m.account, "Work", "Work", FolderRole::Drafts)
        .unwrap();
    assert_eq!(store.list(View::All), [thread]);
    assert_eq!(store.folder_state(m.work).unwrap(), FolderState::default());
}

#[test]
fn an_attachment_name_is_only_a_name() {
    let (store, _, folder) = setup();
    for (uid, name) in ["../../evil", "/etc/passwd", "..", "", "a\\b"]
        .into_iter()
        .enumerate()
    {
        let mut draft = written(&format!("d{uid}"), "x");
        draft.message.attachments = vec![ParsedAttachment {
            filename: name.into(),
            data: b"x".to_vec(),
            ..Default::default()
        }];
        receive(&store, folder, uid as u32 + 1, &draft);
    }
    for draft in store.drafts().unwrap() {
        let path = std::path::Path::new(&draft.attachments[0]);
        assert_eq!(path.parent().unwrap().parent().unwrap(), store.staged_dir());
        assert!(path.is_file(), "{path:?}");
    }
}
