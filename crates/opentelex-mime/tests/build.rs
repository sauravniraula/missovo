use std::path::PathBuf;
use std::process::{Command, Stdio};

use opentelex_core::Error;
use opentelex_core::models::*;
use opentelex_core::store::ParsedMessage;
use opentelex_mime::{Outgoing, build, parse};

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
        display_name: "Jané Doe, PhD".into(),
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
        subject: "Hello".into(),
        body: body.into(),
        ..Default::default()
    }
}

fn parent(message_id: &str) -> Message {
    Message {
        id: 1,
        thread_id: 1,
        account_id: 1,
        folder_id: 1,
        message_id: message_id.into(),
        from: address("", "bob@b.example"),
        to: vec![],
        cc: vec![],
        reply_to: vec![],
        subject: "Hello".into(),
        date: 0,
        text: String::new(),
        html: None,
        remote_images: 0,
        unread: false,
        starred: false,
        outgoing: false,
        unsubscribe: None,
        attachments: vec![],
    }
}

fn send(draft: &Draft) -> (Outgoing, ParsedMessage) {
    let out = build(draft, &account(), None, &[]).unwrap();
    check_wire(&out.raw);
    let parsed = parse(&out.raw);
    (out, parsed)
}

/// What every message on the wire must satisfy.
fn check_wire(raw: &[u8]) {
    let text = std::str::from_utf8(raw).unwrap();
    assert!(text.is_ascii());
    for line in text.split_inclusive('\n') {
        assert!(line.ends_with("\r\n"), "{line:?}");
        assert!(!line[..line.len() - 2].contains('\r'));
        assert!(line.len() <= 1000);
    }
    for line in text.split("\r\n\r\n").next().unwrap().split("\r\n") {
        let name = line.split(':').next().unwrap();
        assert!(
            line.starts_with(' ')
                || [
                    "Message-ID",
                    "Date",
                    "From",
                    "To",
                    "Cc",
                    "Subject",
                    "In-Reply-To",
                    "References",
                    "MIME-Version",
                    "Content-Type",
                ]
                .contains(&name),
            "unexpected header {line:?}"
        );
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("opentelex-mime-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn error(draft: &Draft) -> String {
    match build(draft, &account(), None, &[]) {
        Err(Error::Invalid(message)) => message,
        Err(other) => panic!("wrong kind of error: {other}"),
        Ok(_) => panic!("built a message"),
    }
}

#[test]
fn round_trip() {
    let long = "A long paragraph that needs wrapping. ".repeat(20);
    let body = format!(
        "Hi Bób 😀,\n\n{}\n\n  indented\nFrom here on\n> quoted line\n>> deeper\n\nSee https://a.example/?a=1&b=2.\n\n-- \nJané",
        long.trim()
    );
    let mut d = draft(&body);
    d.subject = "Grüße aus Zürich: ".to_string() + &"sehr lang ".repeat(20);
    d.cc = vec![address("山田 太郎", "yamada@c.example")];
    d.bcc = vec![address("Secret", "secret@d.example")];
    let (out, m) = send(&d);
    assert_eq!(m.text, body);
    assert_eq!(m.subject, d.subject.trim());
    let from = m.from.unwrap();
    assert_eq!(
        (from.name.as_str(), from.email.as_str()),
        ("Jané Doe, PhD", "jane@a.example")
    );
    assert_eq!(m.to, d.to);
    assert_eq!(m.cc, d.cc);
    assert_eq!(m.message_id, out.message_id);
    assert!(out.message_id.ends_with("@a.example"));
    assert!(m.date > 1_700_000_000);
    assert_eq!(out.sender, "jane@a.example");
    assert_eq!(
        out.recipients,
        ["bob@b.example", "yamada@c.example", "secret@d.example"]
    );
    let raw = String::from_utf8(out.raw).unwrap();
    // Encoded parts and boundaries are random enough to contain "bcc".
    assert!(!raw.to_lowercase().contains("\nbcc:") && !raw.contains("secret@"));
    let html = m.html.unwrap();
    assert!(
        html.contains("href=\"https://a.example/?a=1&amp;b=2\""),
        "{html}"
    );
    assert_eq!(html.matches("<blockquote").count(), 2);
    assert!(m.attachments.is_empty());
}

#[test]
fn message_ids_are_unique() {
    let (a, b) = (send(&draft("x")).0, send(&draft("x")).0);
    assert_ne!(a.message_id, b.message_id);
}

#[test]
fn html_part_is_escaped() {
    let (out, _) = send(&draft("<script>alert(1)</script> & <b>"));
    let raw = String::from_utf8(out.raw).unwrap();
    assert!(
        raw.contains("&lt;script&gt;alert(1)&lt;/script&gt; &amp; &lt;b&gt;"),
        "{raw}"
    );
}

#[test]
fn replies_are_threaded() {
    let references = [
        "<root@b.example>".to_string(),
        "mid@b.example".into(),
        "bad id\r\nX: y".into(),
    ];
    let out = build(
        &draft("x"),
        &account(),
        Some(&parent("last@b.example")),
        &references,
    )
    .unwrap();
    check_wire(&out.raw);
    let m = parse(&out.raw);
    assert_eq!(m.in_reply_to.as_deref(), Some("last@b.example"));
    assert_eq!(
        m.references,
        ["root@b.example", "mid@b.example", "last@b.example"]
    );

    let chain: Vec<String> = (0..200).map(|i| format!("{i}@b.example")).collect();
    let out = build(
        &draft("x"),
        &account(),
        Some(&parent("199@b.example")),
        &chain,
    )
    .unwrap();
    check_wire(&out.raw);
    let m = parse(&out.raw);
    assert_eq!(m.references.len(), 50);
    assert_eq!(
        (m.references[0].as_str(), m.references[49].as_str()),
        ("0@b.example", "199@b.example")
    );
}

#[test]
fn headers_cannot_be_injected() {
    for evil in [
        "x\r\nBcc: evil@e.example",
        "x\nBcc: evil@e.example",
        "x\rBcc: evil@e.example",
        "x\r\n\r\n<script>alert(1)</script>",
        "x\u{2028}Bcc: evil@e.example\0\u{85}y",
        "\"\r\n Bcc: evil@e.example",
        "é\r\nBcc: evil@e.example",
    ] {
        let dir = scratch("inject");
        let file = dir.join(evil.replace(['/', '\0'], "_"));
        std::fs::write(&file, "data").unwrap();
        let mut d = draft("hello");
        d.subject = evil.into();
        d.to = vec![address(evil, "bob@b.example")];
        d.cc = vec![address(evil, "carol@b.example")];
        d.attachments = vec![file.to_string_lossy().into_owned()];
        let mut from = account();
        from.display_name = evil.into();
        let out = build(&d, &from, Some(&parent(evil)), &[evil.to_string()]).unwrap();
        check_wire(&out.raw);
        let m = parse(&out.raw);
        assert_eq!(m.text, "hello");
        assert_eq!((m.to.len(), m.cc.len(), m.attachments.len()), (1, 1, 1));
        assert_eq!(m.in_reply_to, None);
        assert_eq!(out.recipients, ["bob@b.example", "carol@b.example"]);
        std::fs::remove_dir_all(dir).unwrap();

        // An address is refused, not repaired.
        let mut d = draft("hello");
        d.to = vec![address("", &format!("bob@b.example{evil}"))];
        error(&d);
        let mut from = account();
        from.email = format!("jane@a.example{evil}");
        assert!(build(&draft("x"), &from, None, &[]).is_err());
    }
}

#[test]
fn recipients_are_checked_and_unique() {
    let mut d = draft("x");
    d.to = vec![
        address("Bob", "bob@B.example"),
        address("", " bob@b.EXAMPLE "),
        address("", "Bob@b.example"),
    ];
    d.cc = vec![
        address("", "bob@b.example"),
        address("", "x@bücher.example"),
    ];
    d.bcc = vec![
        address("", "x@xn--bcher-kva.example"),
        address("", "z@localhost"),
    ];
    let (out, m) = send(&d);
    assert_eq!(
        out.recipients,
        [
            "bob@B.example",
            "Bob@b.example",
            "x@xn--bcher-kva.example",
            "z@localhost"
        ]
    );
    assert_eq!((m.to.len(), m.cc.len()), (2, 1));

    for bad in [
        "",
        "bob",
        "@b.example",
        "bob@",
        "a b@c.example",
        "bob@b..example",
        "bob@-b.example",
        "bob@b.example>",
        "<bob@b.example>",
        "a@b.example,c@d.example",
        ".bob@b.example",
        "\"a b\"@c.example",
        "böb@b.example",
        "bob@b.example;x",
        "a@b@c d",
        "bob@[127.0.0.1]",
    ] {
        let mut d = draft("x");
        d.bcc = vec![address("", bad)];
        assert!(error(&d).contains("is not a valid email address"), "{bad}");
    }
    let mut d = draft("x");
    d.to.clear();
    assert!(error(&d).contains("recipient"));
}

#[test]
fn hidden_recipients_only() {
    let mut d = draft("x");
    d.bcc = std::mem::take(&mut d.to);
    let (out, m) = send(&d);
    assert_eq!(out.recipients, ["bob@b.example"]);
    assert!(!String::from_utf8(out.raw).unwrap().contains("bob@"));
    assert!(
        m.cc.is_empty() && m.to.iter().all(|a| a.email.is_empty()),
        "{:?}",
        m.to
    );
}

#[test]
fn attachments_survive_byte_for_byte() {
    let dir = scratch("files");
    let long = format!("{}.txt", "long name ".repeat(15));
    let files: Vec<(&str, Vec<u8>)> = vec![
        (
            "notes.txt",
            b"unix\nlines\rand\r\nmixed \n\n.\nFrom x\n\xff\xfe".to_vec(),
        ),
        (
            "Jahresabschluß 2025, 日本.pdf",
            (0..=255).cycle().take(5000).collect(),
        ),
        ("quote\"back;slash.csv", b"a,b".to_vec()),
        ("mail.eml", b"Subject: x\n\ny".to_vec()),
        (&long, Vec::new()),
    ];
    let mut d = draft("see files");
    for (name, data) in &files {
        std::fs::write(dir.join(name), data).unwrap();
        d.attachments
            .push(dir.join(name).to_string_lossy().into_owned());
    }
    let (out, m) = send(&d);
    std::fs::remove_dir_all(dir).unwrap();
    assert_eq!(m.text, "see files");
    assert_eq!(m.attachments.len(), files.len());
    for (got, (name, data)) in m.attachments.iter().zip(&files) {
        assert_eq!(got.filename, name.replace('"', "_"));
        assert_eq!(&got.data, data, "{name}");
    }
    assert_eq!(m.attachments[1].mime_type, "application/pdf");
    assert!(
        String::from_utf8(out.raw)
            .unwrap()
            .contains("*=UTF-8''Jahresabschlu%C3%9F")
    );
}

#[test]
fn attachment_problems_are_named() {
    let dir = scratch("problems");
    let mut d = draft("x");
    d.attachments = vec![dir.join("gone.pdf").to_string_lossy().into_owned()];
    assert!(error(&d).contains("\"gone.pdf\" no longer exists"));
    d.attachments = vec![dir.to_string_lossy().into_owned()];
    assert!(error(&d).contains("is not a file"));

    let half = std::fs::File::create(dir.join("half.bin")).unwrap();
    half.set_len(13 * 1024 * 1024).unwrap();
    let path = dir.join("half.bin").to_string_lossy().into_owned();
    d.attachments = vec![path.clone(), path];
    assert!(error(&d).contains("larger than 25 MB"));
    d.attachments.pop();
    assert!(build(&d, &account(), None, &[]).is_ok());
    std::fs::remove_dir_all(dir).unwrap();
    assert!(error(&draft(&"x".repeat(26 * 1024 * 1024))).contains("larger than 25 MB"));
}

const READER: &str = r#"
import email, email.policy, sys
raw = sys.stdin.buffer.read()
m = email.message_from_bytes(raw, policy=email.policy.default)
def walk(p):
    assert not p.defects, (p.get_content_type(), p.defects)
    for name, value in p.items():
        assert not value.defects, (name, value.defects)
    if p.is_multipart():
        for c in p.iter_parts():
            walk(c)
walk(m)
assert m["Bcc"] is None
assert m["Date"].datetime.year >= 2025
assert m["Subject"] == "Grüße: 日本 " + "wort " * 30 + "ende", m["Subject"]
assert m["From"].addresses[0].display_name == "Jané Doe, PhD", m["From"]
assert m["From"].addresses[0].addr_spec == "jane@a.example"
assert [(a.display_name, a.addr_spec) for a in m["To"].addresses] == [("Bob \"B\" O'Neil", "bob@b.example"), ("", "carol@c.example")]
assert m["In-Reply-To"].strip() == "<last@b.example>"
assert m["References"].split() == ["<root@b.example>", "<last@b.example>"]
assert m["Message-ID"].strip().endswith("@a.example>")
assert m.get_content_type() == "multipart/mixed"
alternative, attachment = m.iter_parts()
plain, html = alternative.iter_parts()
assert plain.get_content_type() == "text/plain"
assert plain.get_param("format") == "flowed"
text = plain.get_content().replace("\r\n", "\n")
assert text.startswith("Héllo\n\n> quoted\n"), repr(text)
assert html.get_content_type() == "text/html"
assert '<a href="https://a.example/"' in html.get_content()
assert attachment.get_filename() == "Übersicht, final.pdf", attachment.get_filename()
assert attachment.get_content_disposition() == "attachment"
assert attachment.get_content() == bytes(range(256))
print("ok")
"#;

#[test]
fn python_reads_the_message() {
    let dir = scratch("python");
    let file = dir.join("Übersicht, final.pdf");
    std::fs::write(&file, (0..=255).collect::<Vec<u8>>()).unwrap();
    let mut d = draft("Héllo\n\n> quoted\nhttps://a.example/");
    d.subject = format!("Grüße: 日本 {}ende", "wort ".repeat(30));
    d.to = vec![
        address("Bob \"B\" O'Neil", "bob@b.example"),
        address("", "carol@c.example"),
    ];
    d.bcc = vec![address("", "hidden@d.example")];
    d.attachments = vec![file.to_string_lossy().into_owned()];
    let references = ["root@b.example".to_string()];
    let out = build(&d, &account(), Some(&parent("last@b.example")), &references).unwrap();
    std::fs::remove_dir_all(dir).unwrap();

    let Ok(mut python) = Command::new("python3")
        .args(["-c", READER])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    else {
        eprintln!("skipped: python3 is not installed");
        return;
    };
    std::io::Write::write_all(&mut python.stdin.take().unwrap(), &out.raw).unwrap();
    let result = python.wait_with_output().unwrap();
    assert!(
        result.status.success() && result.stdout.starts_with(b"ok"),
        "{}\n{}",
        String::from_utf8_lossy(&result.stderr),
        String::from_utf8_lossy(&out.raw)
    );
}
