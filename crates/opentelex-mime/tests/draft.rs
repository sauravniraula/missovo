//! Copies in the Drafts folder: what goes up, what comes down, and what must
//! not be in the mail that is sent in the end.

use opentelex_core::Error;
use opentelex_core::models::*;
use opentelex_mime::*;

const KEY: &str = "0123456789abcdef0123456789abcdef";

fn address(name: &str, email: &str) -> Address {
    Address {
        name: name.into(),
        email: email.into(),
    }
}

fn account() -> Account {
    let endpoint = Endpoint {
        host: "mail.a.example".into(),
        port: 993,
        security: Security::Tls,
    };
    Account {
        id: 1,
        email: "jane@a.example".into(),
        display_name: "Jané Doe".into(),
        color: String::new(),
        signature: String::new(),
        auth: AuthKind::Password,
        server: ServerSettings {
            provider: "imap".into(),
            username: "jane".into(),
            imap: endpoint.clone(),
            smtp: endpoint,
            auth: vec![AuthKind::Password],
            hint: None,
            help_url: None,
        },
        status: "idle".into(),
        last_error: None,
        last_sync: None,
    }
}

fn draft(body: &str) -> Draft {
    Draft {
        to: vec![address("Bob", "bob@b.example")],
        cc: vec![address("山田", "yamada@c.example")],
        bcc: vec![address("Secret", "secret@d.example")],
        subject: "Grüße".into(),
        body: body.into(),
        updated_at: 1_780_000_000,
        ..Default::default()
    }
}

fn text(raw: &[u8]) -> String {
    String::from_utf8_lossy(raw).into_owned()
}

const FORMATTED: &str = concat!(
    "From: Jane <jane@a.example>\r\nTo: old@b.example\r\nBcc: hidden@b.example\r\n",
    "Subject: Old\r\nMessage-ID: <old@a.example>\r\nIn-Reply-To: <q@b.example>\r\n",
    "X-Opentelex-Draft: 0123456789abcdef0123456789abcdef\r\nX-Mailer: Other\r\n",
    "MIME-Version: 1.0\r\nContent-Type: multipart/alternative;\r\n boundary=\"b1\"\r\n\r\n",
    "--b1\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nSome bold words\r\n",
    "--b1\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<div>Some <b>bold</b> words</div>\r\n--b1--\r\n",
);

#[test]
fn a_draft_comes_back_as_it_went_up() {
    let long = "A long paragraph that must not be wrapped. ".repeat(40);
    let body = format!("Hi Bób 😀,\n\n  indented\n> quoted\nFrom here\n.\n{long}end\n\n-- \nJané");
    let mut d = draft(&body);
    let dir = std::env::temp_dir().join(format!("opentelex-draft-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("plan é.bin");
    std::fs::write(&file, [0, 1, 2, 255]).unwrap();
    d.attachments = vec![file.to_string_lossy().into_owned()];
    let references = ["root@b.example".into(), "last@b.example".into()];
    let (raw, id) = build_draft(&d, &account(), KEY, &references, None).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    let back = parse_draft(&raw);
    assert_eq!(back.message.text, body);
    assert_eq!(back.message.subject, d.subject);
    assert_eq!(
        (&back.message.to, &back.message.cc, &back.bcc),
        (&d.to, &d.cc, &d.bcc)
    );
    assert_eq!(back.key.as_deref(), Some(KEY));
    assert_eq!(back.message.message_id, id);
    assert_eq!(back.message.in_reply_to.as_deref(), Some("last@b.example"));
    assert_eq!(back.message.references, references);
    assert_eq!(back.message.date, 1_780_000_000);
    assert_eq!(back.message.attachments[0].filename, "plan é.bin");
    assert_eq!(back.message.attachments[0].data, [0, 1, 2, 255]);
    assert!(!back.formatted);
    assert_eq!(draft_ids(&raw), (Some(id), Some(KEY.into())));
}

#[test]
fn unfinished_drafts_can_be_saved() {
    let mut d = Draft {
        body: "x".into(),
        ..Default::default()
    };
    let (raw, _) = build_draft(&d, &account(), KEY, &[], None).unwrap();
    assert!(parse_draft(&raw).message.to.is_empty());
    for (typed, back) in [
        ("ann", address("", "ann")),
        ("ann@", address("", "ann@")),
        ("jö", address("jö", "")),
        ("a b, c@d", address("a b, c@d", "")),
        (
            "x\r\nBcc: evil@e.example",
            address("x Bcc: evil@e.example", ""),
        ),
    ] {
        d.to = vec![address("", typed)];
        let (raw, _) = build_draft(&d, &account(), KEY, &[], None).unwrap();
        let m = parse_draft(&raw);
        assert_eq!(m.message.to, [back], "{typed}");
        assert!(m.bcc.is_empty() && m.message.text == "x", "{}", text(&raw));
    }
}

#[test]
fn only_the_headers_of_a_formatted_draft_are_replaced() {
    let old = parse_draft(FORMATTED.as_bytes());
    assert!(old.formatted);
    assert_eq!(old.bcc[0].email, "hidden@b.example");
    let d = draft(&old.message.text);
    let (raw, id) = build_draft(
        &d,
        &account(),
        KEY,
        &["q@b.example".into()],
        Some(FORMATTED.as_bytes()),
    )
    .unwrap();
    let new = parse_draft(&raw);
    assert_eq!(new.message.html, old.message.html);
    assert!(raw.ends_with(FORMATTED.split_once("\r\n\r\n").unwrap().1.as_bytes()));
    assert!(new.formatted);
    assert_eq!((&new.message.to, &new.bcc), (&d.to, &d.bcc));
    assert_eq!(new.message.subject, "Grüße");
    assert_eq!(new.message.message_id, id);
    assert_eq!(new.message.in_reply_to.as_deref(), Some("q@b.example"));
    let raw = text(&raw);
    assert!(!raw.contains("old@") && !raw.contains("hidden@") && !raw.contains("X-Mailer"));
    for once in [
        "MIME-Version:",
        "Subject:",
        "Message-ID:",
        "X-Opentelex-Draft:",
    ] {
        assert_eq!(raw.matches(once).count(), 1, "{once} {raw}");
    }
}

#[test]
fn neither_key_nor_bcc_is_sent() {
    let plain = build(&draft("Hello"), &account(), None, &[]).unwrap();
    let formatted =
        build_formatted(&draft("Hello"), &account(), None, &[], FORMATTED.as_bytes()).unwrap();
    assert!(parse(&formatted.raw).html.unwrap().contains("<b>bold</b>"));
    for out in [plain, formatted] {
        assert_eq!(
            out.recipients,
            ["bob@b.example", "yamada@c.example", "secret@d.example"]
        );
        let raw = text(&out.raw).to_lowercase();
        let head = raw.split_once("\r\n\r\n").unwrap().0;
        assert!(!raw.contains("opentelex") && !raw.contains(KEY), "{raw}");
        assert!(
            !head.contains("\r\nbcc") && !raw.contains("secret@"),
            "{raw}"
        );
        assert!(
            !raw.contains("hidden@") && !raw.contains("x-mailer"),
            "{raw}"
        );
    }
}

#[test]
fn formatting_that_smtp_would_break_is_not_sent() {
    let long = format!("<b>{}</b>\r\n--b1--", "x".repeat(1200));
    for bad in [
        FORMATTED.replace("<b>bold</b> words</div>\r\n--b1--", &long),
        FORMATTED.replace("<b>bold</b>", "<b>bold\n</b>"),
        FORMATTED.replace("<b>bold</b>", "<b>bold\0</b>"),
    ] {
        assert_ne!(bad, FORMATTED);
        let result = build_formatted(&draft("x"), &account(), None, &[], bad.as_bytes());
        assert!(matches!(result, Err(Error::Invalid(_))));
        // It can still be kept as a draft.
        build_draft(&draft("x"), &account(), KEY, &[], Some(bad.as_bytes())).unwrap();
    }
}

#[test]
fn bare_paragraphs_are_not_formatting() {
    let formatted = |html: &str| {
        let raw = format!("Content-Type: text/html; charset=utf-8\r\n\r\n{html}");
        parse_draft(raw.as_bytes()).formatted
    };
    for plain in [
        "Hi",
        "<div dir=\"ltr\">Hi<div><br></div><div>a &lt; b</div></div>",
        "<html><body><p>Hi</p><p>there<br></p></body></html>",
    ] {
        assert!(!formatted(plain), "{plain}");
    }
    for rich in [
        "a <b>b</b>",
        "<div style=\"color:red\">Hi</div>",
        "<ul><li>x</li></ul>",
        "<a href=\"https://x.example\">here</a>",
        "<blockquote>x</blockquote>",
        "<img src=\"cid:x\">",
    ] {
        assert!(formatted(rich), "{rich}");
    }
}

#[test]
fn only_real_keys_count() {
    for bad in [
        "",
        "x",
        "0123456789ABCDEF0123456789ABCDEF",
        "0123456789abcdef0123456789abcdef0",
    ] {
        let raw = format!("X-Opentelex-Draft: {bad}\r\n\r\nx");
        assert_eq!(parse_draft(raw.as_bytes()).key, None, "{bad}");
    }
}
