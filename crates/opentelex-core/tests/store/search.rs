//! Search as the user types it.

use opentelex_core::MailAccess;
use opentelex_core::models::*;
use opentelex_core::store::*;

use crate::support::*;

#[test]
fn words() {
    let (store, m) = setup();
    let text = |id: &str, date, subject: &str, body: &str| ParsedMessage {
        subject: subject.into(),
        text: body.into(),
        ..mail(id, date)
    };
    let a = put(
        &store,
        m.inbox,
        1,
        text("a", 1, "Café résumé", "Meeting about the quarterly report"),
    );
    let b = put(
        &store,
        m.inbox,
        2,
        text("b", 2, "Other", "The report is a quarter late"),
    );
    assert_eq!(store.find("cafe RESUME"), [a]);
    assert_eq!(store.find("café"), [a]);
    assert_eq!(store.find("report"), [b, a]);
    assert_eq!(
        store.find("report quarterl"),
        [a],
        "prefix of the last word"
    );
    assert!(
        store.find("quarterl report").is_empty(),
        "but only of the last"
    );
    assert_eq!(store.find("\"quarterly report\""), [a]);
    assert!(store.find("\"report quarterly\"").is_empty());
    assert_eq!(store.find("  "), [b, a], "nothing typed yet");
    assert!(store.find("!?").is_empty());
}

#[test]
fn operators() {
    let (store, m) = setup();
    let day = 86_400;
    let y2024 = 1_704_067_200;
    let file = ParsedAttachment {
        filename: "budget.xlsx".into(),
        data: vec![1],
        ..Default::default()
    };
    let first = ParsedMessage {
        subject: "Trip to Rome".into(),
        cc: vec![person("Cleo Smith", "cleo@corp.example")],
        attachments: vec![file],
        ..mail("a", y2024 + 10 * day)
    };
    let second = ParsedMessage {
        from: Some(person("Bob Rome", "bob@corp.example")),
        subject: "Lunch".into(),
        ..mail("b", y2024 + 40 * day)
    };
    let a = put(&store, m.inbox, 1, first);
    let b = put_flagged(
        &store,
        m.inbox,
        2,
        Flags {
            seen: true,
            flagged: true,
        },
        second,
    );
    for (query, expected) in [
        ("rome", vec![b, a]),
        ("subject:rome", vec![a]),
        ("from:rome", vec![b]),
        ("from:bob@corp.example", vec![b]),
        ("FROM:bo lunch", vec![b]),
        ("from:\"bob rome\"", vec![b]),
        ("to:cleo", vec![a]),
        ("to:corp", vec![a]),
        ("has:attachment", vec![a]),
        ("budget", vec![a]),
        ("has:attachment lunch", vec![]),
        ("is:unread", vec![a]),
        ("is:read", vec![b]),
        ("is:starred", vec![b]),
        ("is:starred rome", vec![b]),
        ("after:2024-01-20", vec![b]),
        ("before:2024-01-20", vec![a]),
        ("before:2024-01-20 after:2024-01-05 rome", vec![a]),
        ("before:2024-01-20 after:2024-01-25", vec![]),
        ("from:", vec![b, a]),
        ("nosuch:thing", vec![]),
    ] {
        assert_eq!(store.find(query), expected, "{query}");
    }
}

#[test]
fn the_view_still_applies() {
    let (store, m) = setup();
    let inbox = put(&store, m.inbox, 1, mail("a", 1));
    let trash = put(&store, m.trash, 1, mail("b", 2));
    let search = |view| {
        let query = ThreadQuery {
            view,
            search: Some("body".into()),
            ..Default::default()
        };
        ids(&store.threads(&query).unwrap())
    };
    assert_eq!(
        (search(View::Inbox), search(View::Trash)),
        (vec![inbox], vec![trash])
    );
}

#[test]
fn results_come_in_pages() {
    let (store, m) = setup();
    for i in 0..30 {
        put(&store, m.inbox, i + 1, mail(&format!("m{i}"), i as i64 / 3));
    }
    let mut query = ThreadQuery {
        search: Some("body".into()),
        limit: 7,
        ..Default::default()
    };
    let mut seen = Vec::new();
    loop {
        let page = store.threads(&query).unwrap();
        seen.extend(ids(&page));
        query.cursor = page.next_cursor;
        if query.cursor.is_none() {
            break;
        }
    }
    assert_eq!(seen, store.list(View::Inbox));
}

#[test]
fn deleted_mail_is_no_longer_found() {
    let (store, m) = setup();
    put(&store, m.inbox, 1, mail("a", 1));
    assert_eq!(store.find("body").len(), 1);
    store.remove_uids(m.inbox, &[1]).unwrap();
    assert!(store.find("body").is_empty());
    assert_eq!(store.count("fts_docsize"), 0);
}

#[test]
fn no_input_is_a_syntax_error() {
    let (store, m) = setup();
    put(&store, m.inbox, 1, mail("a", 1));
    let pieces = [
        "\"",
        "'",
        "*",
        "(",
        ")",
        "^",
        "-",
        "+",
        ":",
        "{",
        "}",
        ",",
        "\\",
        "%",
        ";",
        "AND",
        "OR",
        "NOT",
        "NEAR",
        "NEAR(",
        "from:",
        "to:",
        "subject:",
        "has:",
        "is:",
        "before:",
        "after:",
        "body",
        "a",
        " ",
        "\0",
        "\n",
        "\u{301}",
        "\u{1f600}",
        "日本",
        "é",
        "2024-01-01",
        "rowid",
        "sender",
        "--",
        "/*",
        "\u{202e}",
        "\u{e000}",
        "٣",
    ];
    // Every pair and a lot of longer combinations.
    for a in pieces {
        for b in pieces {
            store.find(&format!("{a}{b}"));
            store.find(&format!("body {a}{b} x"));
        }
    }
    let mut state = 7usize;
    for _ in 0..3000 {
        let mut query = String::new();
        for _ in 0..8 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            query += pieces[(state >> 33) % pieces.len()];
        }
        store.find(&query);
    }
    store.find(&"word ".repeat(2000));
    store.find(&"x".repeat(100_000));
}
