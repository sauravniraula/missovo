//! Attachment files.

use opentelex_core::store::*;
use opentelex_core::{Error, MailAccess};

use crate::support::*;

fn file(name: &str, data: &[u8]) -> ParsedAttachment {
    ParsedAttachment {
        filename: name.into(),
        mime_type: "text/plain".into(),
        data: data.to_vec(),
        ..Default::default()
    }
}

fn with(id: &str, files: Vec<ParsedAttachment>) -> ParsedMessage {
    ParsedMessage {
        attachments: files,
        ..mail(id, 1)
    }
}

#[test]
fn names_never_reach_the_file_system() {
    let (store, m) = setup();
    let names = ["../../evil", "/etc/passwd", "a\0b", "..\\..\\x", "", "CON"];
    let files = names.iter().map(|n| file(n, n.as_bytes())).collect();
    let thread = put(&store, m.inbox, 1, with("a", files));
    let detail = store.thread(thread).unwrap();
    assert!(detail.thread.has_attachments);
    for (attachment, name) in detail.messages[0].attachments.iter().zip(names) {
        assert_eq!(attachment.filename, name);
        let (_, path) = store.attachment(attachment.id).unwrap();
        assert!(path.starts_with(store.path().with_file_name("opentelex-attachments")));
        let stem = path.file_name().unwrap().to_str().unwrap();
        assert!(stem.len() == 64 && stem.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(std::fs::read(&path).unwrap(), name.as_bytes());
    }
    assert!(matches!(store.attachment(999), Err(Error::NotFound(_))));
}

#[test]
fn a_file_goes_with_its_last_reference() {
    let (store, m) = setup();
    put(
        &store,
        m.inbox,
        1,
        with(
            "a",
            vec![file("x", b"same"), file("y", b"same"), file("z", b"own")],
        ),
    );
    put(
        &store,
        m.archive,
        9,
        with(
            "a",
            vec![file("x", b"same"), file("y", b"same"), file("z", b"own")],
        ),
    );
    put(&store, m.inbox, 2, with("b", vec![file("w", b"same")]));
    assert_eq!(store.files().len(), 2);
    store.remove_uids(m.inbox, &[1]).unwrap();
    assert_eq!(store.files().len(), 2, "the archive still has a copy");
    store.remove_uids(m.archive, &[9]).unwrap();
    assert_eq!(store.files().len(), 1);
    store.remove_uids(m.inbox, &[2]).unwrap();
    assert!(store.files().is_empty());
}

#[test]
fn deletions_interrupted_by_a_crash_are_completed() {
    let (store, m) = setup();
    put(&store, m.inbox, 1, with("a", vec![file("x", b"data")]));
    // Rows deleted, process gone before the file was.
    let sql = store.sql();
    sql.execute_batch("PRAGMA foreign_keys = ON; DELETE FROM contents")
        .unwrap();
    assert_eq!(store.files().len(), 1);
    store.again();
    assert!(store.files().is_empty());
}

#[test]
fn a_damaged_file_is_reported_and_repaired_by_the_next_copy() {
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 1, with("a", vec![file("x", b"data")]));
    let id = store.thread(thread).unwrap().messages[0].attachments[0].id;
    std::fs::write(&store.files()[0], b"da").unwrap();
    assert!(matches!(store.attachment(id), Err(Error::Storage(_))));
    put(&store, m.inbox, 2, with("b", vec![file("x", b"data")]));
    assert!(store.attachment(id).is_ok());
}

#[test]
fn inline_images() {
    let (store, m) = setup();
    let image = ParsedAttachment {
        mime_type: "image/png".into(),
        content_id: Some("<logo@x>".into()),
        inline: true,
        ..file("logo.png", b"png")
    };
    let html = ParsedAttachment {
        mime_type: "text/html".into(),
        ..image.clone()
    };
    let thread = put(&store, m.inbox, 1, with("a", vec![image, html]));
    let detail = store.thread(thread).unwrap();
    assert!(
        !detail.thread.has_attachments,
        "inline images are not a paper clip"
    );
    let images = store.inline_images(detail.messages[0].id).unwrap();
    assert_eq!(images.len(), 1);
    assert_eq!(
        (images[0].0.as_str(), images[0].1.as_str()),
        ("logo@x", "image/png")
    );
    assert_eq!(std::fs::read(&images[0].2).unwrap(), b"png");
}
