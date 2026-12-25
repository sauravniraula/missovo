use opentelex_core::store::ParsedMessage;
use opentelex_mime::parse;

fn mail(s: &str) -> ParsedMessage {
    parse(s.replace('\n', "\r\n").as_bytes())
}

#[test]
fn plain_message() {
    let m = mail(
        "From: \"Doe, Jane\" <jane@a.example>\nTo: Bob <bob@b.example>, carol@c.example\nCc: Team: x@d.example, y@d.example;\n\
         Reply-To: list@a.example\nSubject: Hello\n  there\nDate: Tue, 1 Jul 2025 10:00:00 +0200\nMessage-ID: <1@a.example>\n\
         In-Reply-To: <0@b.example>\nReferences: <a@b.example>\n <0@b.example> <a@b.example>\n\nHi\n\nBye\n\n",
    );
    let from = m.from.unwrap();
    assert_eq!(
        (from.name.as_str(), from.email.as_str()),
        ("Doe, Jane", "jane@a.example")
    );
    let emails = |list: &[opentelex_core::models::Address]| {
        list.iter().map(|a| a.email.clone()).collect::<Vec<_>>()
    };
    assert_eq!(emails(&m.to), ["bob@b.example", "carol@c.example"]);
    assert_eq!(emails(&m.cc), ["x@d.example", "y@d.example"]);
    assert_eq!(emails(&m.reply_to), ["list@a.example"]);
    assert_eq!(m.subject, "Hello there");
    assert_eq!(m.date, 1_751_356_800);
    assert_eq!(m.message_id, "1@a.example");
    assert_eq!(m.in_reply_to.as_deref(), Some("0@b.example"));
    assert_eq!(m.references, ["a@b.example", "0@b.example"]);
    assert_eq!(m.text, "Hi\n\nBye");
    assert_eq!(m.html, None);
    assert!(m.attachments.is_empty());
}

#[test]
fn encoded_names_and_split_characters() {
    let m = mail(
        "From: =?UTF-8?Q?J=C3=BCrgen_M=C3?= =?UTF-8?Q?=BCller?= <j@a.example>\n\
         To: =?ISO-2022-JP?B?GyRCOzNFRBsoQg==?= <y@a.example>\n\
         Subject: =?utf-8?B?5pel?=\n =?utf-8?B?5pys?= and =?windows-1251?Q?=CF=F0=E8?=\n\n",
    );
    assert_eq!(m.from.unwrap().name, "Jürgen Müller");
    assert_eq!(m.to[0].name, "山田");
    assert_eq!(m.subject, "日本 and При");
}

#[test]
fn hostile_header_values_are_cleaned() {
    let m = mail(
        "From: =?utf-8?Q?PayPal=0D=0ABcc:_x=E2=80=AE?= <evil@a.example>\nSubject: =?utf-8?Q?a=0D=0AX-Evil:_1=00?=\n\nx",
    );
    assert_eq!(m.from.unwrap().name, "PayPal Bcc: x");
    assert_eq!(m.subject, "a X-Evil: 1");
    // Signatures cover the last of duplicate fields, so that one is shown.
    let m = mail("From: added@e.example\nFrom: signed@a.example\n\nx");
    assert_eq!(m.from.unwrap().email, "signed@a.example");
    let m = mail("Sender: <s@a.example>\n\nx");
    assert_eq!(m.from.unwrap().email, "s@a.example");
}

#[test]
fn body_charsets() {
    for (charset, bytes, want) in [
        ("iso-8859-1", &b"caf\xe9"[..], "café"),
        ("windows-1252", b"\x93hi\x94 \x80", "“hi” €"),
        ("koi8-r", b"\xf0\xd2\xc9", "При"),
        ("shift_jis", b"\x93\xfa\x96\x7b", "日本"),
        ("gb2312", b"\xc4\xe3\xba\xc3", "你好"),
        ("euc-kr", b"\xc7\xd1\xb1\xdb", "한글"),
        ("iso-2022-jp", b"\x1b$B;3ED\x1b(B", "山田"),
        ("big5", b"\xa7A\xa6n", "你好"),
        ("utf-8", "naïve 😀".as_bytes(), "naïve 😀"),
        // Missing, wrong or unknown labels.
        ("us-ascii", "naïve".as_bytes(), "naïve"),
        ("us-ascii", b"caf\xe9", "café"),
        ("x-nonsense", b"caf\xe9", "café"),
        ("", "日本".as_bytes(), "日本"),
    ] {
        let head = format!("Content-Type: text/plain; charset=\"{charset}\"\r\n\r\n");
        let m = parse(&[head.as_bytes(), bytes].concat());
        assert_eq!(m.text, want, "{charset}");
    }
    let html = b"Content-Type: text/html\r\n\r\n<meta charset=windows-1251><p>\xcf\xf0\xe8";
    assert_eq!(parse(html).text, "При");
    let raw_header = b"Subject: caf\xe9\r\nContent-Type: text/plain; charset=iso-8859-1\r\n\r\nx";
    assert_eq!(parse(raw_header).subject, "café");
    let raw_word = b"Subject: =?iso-8859-1?Q?caf\xe9_=E9?= \xe9\r\n\r\nx";
    assert_eq!(parse(raw_word).subject, "café é é");
}

#[test]
fn flowed_text_is_joined() {
    let m = mail(
        "Content-Type: text/plain; format=flowed; charset=utf-8\nContent-Transfer-Encoding: quoted-printable\n\n\
         one=20\ntwo\n> quoted=20\n> more\n--=20\nme\n",
    );
    assert_eq!(m.text, "one two\n> quoted more\n-- \nme");
}

const NESTED: &str = "Subject: s
Content-Type: multipart/mixed; boundary=outer

preamble
--outer
Content-Type: multipart/related; boundary=\"outer-2\"

--outer-2
Content-Type: multipart/alternative; boundary=alt

--alt
Content-Type: text/plain

plain
--alt
Content-Type: text/html

<p>rich <img src=\"cid:Logo%40x\"></p>
--alt--
--outer-2
Content-Type: image/png; name=logo.png
Content-ID: <Logo@x>
Content-Disposition: inline
Content-Transfer-Encoding: base64

aGVsbG8=
--outer-2
Content-Type: image/png; name=unused.png
Content-ID: <unused@x>
Content-Transfer-Encoding: base64

aGVsbG8=
--outer-2--
--outer
Content-Type: message/rfc822

Subject: Inner / mail
Content-Type: multipart/mixed; boundary=in

--in
Content-Type: application/pdf

x
--in--
--outer
Content-Type: application/ms-tnef; name=\"winmail.dat\"
Content-Transfer-Encoding: base64

eJ8+Ig==
--outer
Content-Type: text/plain

list footer
--outer--
epilogue
";

#[test]
fn nested_multiparts() {
    let m = mail(NESTED);
    assert_eq!(m.text, "rich\n\nlist footer");
    let html = m.html.unwrap();
    assert!(html.contains("rich") && html.contains("list footer"));
    assert!(!html.contains("epilogue") && !html.contains("preamble"));
    let found: Vec<_> = m
        .attachments
        .iter()
        .map(|a| {
            (
                a.filename.as_str(),
                a.mime_type.as_str(),
                a.content_id.as_deref(),
                a.inline,
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            ("logo.png", "image/png", Some("Logo@x"), true),
            ("unused.png", "image/png", Some("unused@x"), false),
            ("Inner - mail.eml", "message/rfc822", None, false),
            ("winmail.dat", "application/ms-tnef", None, false),
        ]
    );
    assert_eq!(m.attachments[0].data, b"hello");
    assert!(
        m.attachments[2]
            .data
            .starts_with(b"Subject: Inner / mail\r\n")
    );
    assert!(m.attachments[2].data.ends_with(b"--in--"));
}

#[test]
fn html_only_mail_gets_text() {
    let m = mail(
        "Content-Type: text/html; charset=utf-8\n\n<html><head><title>no</title><style>p{color:red}</style>\
         <script>var no = 1 < 2;</script></head><body><div style=\"display:none\">hidden preview</div>\
         <h1>Big&nbsp;news</h1><p>One<br>two   three &amp; four</p><ul><li>a<li>b</ul>\
         <table><tr><td>x</td><td>y</td></tr><tr><td>z</td></tr></table>\
         <blockquote>said<br>before</blockquote><pre>a  b\nc</pre></body></html>",
    );
    assert_eq!(
        m.text,
        "Big news\n\nOne\ntwo three & four\n\n- a\n- b\n\nx y\nz\n\n> said\n> before\n\na  b\nc"
    );
}

#[test]
fn html_wins_for_text_unless_empty() {
    let make = |plain: &str| {
        mail(&format!(
            "Content-Type: multipart/alternative; boundary=b\n\n--b\n\n{plain}\n--b\nContent-Type: text/html\n\n<b>rich</b>\n--b--\n"
        ))
    };
    let m = make("plain");
    assert_eq!(
        (m.text.as_str(), m.html.as_deref()),
        ("rich", Some("<b>rich</b>"))
    );
    assert_eq!(make(" ").text, "rich");
}

#[test]
fn dates_and_ids_have_fallbacks() {
    let received = "Received: from a by b; Tue, 1 Jul 2025 08:00:00 +0000\nReceived: from c by a; Mon, 30 Jun 2025 08:00:00 +0000\n";
    assert_eq!(
        mail(&format!("{received}Subject: x\n\n")).date,
        1_751_356_800
    );
    assert_eq!(
        mail(&format!("{received}Date: garbage\n\n")).date,
        1_751_356_800
    );
    assert_eq!(mail("Subject: x\n\n").date, 0);
    assert_eq!(mail("Date: 99 Foo 20 99:99\n\n").date, 0);

    let (a, b, c) = (
        mail("Subject: x\n\na"),
        mail("Subject: x\n\na"),
        mail("Subject: x\n\nb"),
    );
    assert_eq!(a.message_id, b.message_id);
    assert_ne!(a.message_id, c.message_id);
    assert!(a.message_id.ends_with("@missovo.invalid"));
    assert_eq!(
        mail("In-Reply-To: your message of today\n\n").in_reply_to,
        None
    );
    assert_eq!(
        mail("Message-ID: bare@x.example\n\n").message_id,
        "bare@x.example"
    );
}

#[test]
fn unsubscribe_targets() {
    for (value, want) in [
        (
            "<mailto:u@x.example>, <https://x.example/u?a=1>",
            Some("https://x.example/u?a=1"),
        ),
        (
            "<http://x.example/u>, <mailto:u@x.example>",
            Some("http://x.example/u"),
        ),
        (
            "<mailto:u@x.example?subject=stop>",
            Some("mailto:u@x.example?subject=stop"),
        ),
        (
            "<https://x.example/long\n path>",
            Some("https://x.example/longpath"),
        ),
        ("https://x.example/bare", Some("https://x.example/bare")),
        (
            "=?us-ascii?Q?=3Chttps=3A=2F=2Fx=2Eexample=2Fq=3E?=",
            Some("https://x.example/q"),
        ),
        (
            "<javascript:alert(1)>, <file:///etc/passwd>, <data:text/html,x>",
            None,
        ),
        ("nothing", None),
    ] {
        let m = mail(&format!("List-Unsubscribe: {value}\n\n"));
        assert_eq!(m.unsubscribe.as_deref(), want, "{value}");
    }
}

#[test]
fn attachment_names() {
    for (header, want) in [
        (
            "attachment; filename=\"../../.ssh/authorized_keys\"",
            "authorized_keys",
        ),
        ("attachment; filename=\"C:\\\\temp\\\\a.exe\"", "a.exe"),
        (
            "attachment; filename*=UTF-8''%E2%82%AC%20rates.pdf",
            "€ rates.pdf",
        ),
        (
            "attachment; filename*0*=utf-8''r%C3%A9; filename*1=\"sum.pdf\"",
            "résum.pdf",
        ),
        (
            "attachment; filename=\"=?utf-8?B?csOpc3Vtw6kucGRm?=\"",
            "résumé.pdf",
        ),
        (
            "attachment; filename*=UTF-8''gpj%E2%80%AEexe.scr",
            "gpjexe.scr",
        ),
        ("attachment; filename*=UTF-8''..%2F..%2Fx.sh", "x.sh"),
        ("attachment; filename=\"..\"", "attachment.pdf"),
        ("attachment", "attachment.pdf"),
    ] {
        let m = mail(&format!(
            "Content-Type: application/pdf\nContent-Disposition: {header}\n\nx"
        ));
        assert_eq!(m.attachments[0].filename, want, "{header}");
    }
}

#[test]
fn text_attachments_are_not_body() {
    let m = mail(
        "Content-Type: multipart/mixed; boundary=b\n\n--b\n\nbody\n--b\nContent-Type: text/plain; name=notes.txt\n\nnotes\n\
         --b\nContent-Type: text/html\nContent-Disposition: attachment; filename=page.html\n\n<script>1</script>\n\
         --b\nContent-Type: text/calendar; method=REQUEST\n\nBEGIN:VCALENDAR\n--b--",
    );
    assert_eq!(m.text, "body");
    assert_eq!(m.html, None);
    let names: Vec<_> = m.attachments.iter().map(|a| a.filename.as_str()).collect();
    assert_eq!(names, ["notes.txt", "page.html", "invite.ics"]);
    assert_eq!(m.attachments[1].data, b"<script>1</script>");
}

#[test]
fn broken_structure_still_shows_text() {
    for (raw, want) in [
        (
            "just some text\nwithout headers",
            "just some text\nwithout headers",
        ),
        ("\n\nstarts blank", "starts blank"),
        (
            "From x@y Tue Jul  1 10:00:00 2025\nSubject: s\n\nmbox",
            "mbox",
        ),
        ("Subject: s\nbroken line\nX-A: b\n\nbody", "body"),
        (
            "Content-Type: multipart/mixed\n\n--guess\nContent-Type: text/plain\n\nfound\n--guess--",
            "found",
        ),
        (
            "Content-Type: multipart/mixed; boundary=zz\n\nno boundary here",
            "no boundary here",
        ),
        (
            "Content-Type: multipart/mixed; boundary=b\n\n--b\n\ncut off",
            "cut off",
        ),
        (
            "Content-Type: ;;;\nContent-Transfer-Encoding: rot13\n\nodd",
            "odd",
        ),
        (
            "Content-Type: text/plain\nContent-Transfer-Encoding: base64\n\naGVsbG8",
            "hello",
        ),
    ] {
        assert_eq!(mail(raw).text, want, "{raw:?}");
    }
    assert_eq!(parse(b"").text, "");
    assert_eq!(mail("Subject: only headers").subject, "only headers");
    assert_eq!(
        mail("Subject: x\n\n<!DOCTYPE html><p>sniffed</p>")
            .html
            .as_deref(),
        Some("<p>sniffed</p>")
    );
}

/// Input made to blow the stack or take quadratic time or space.
#[test]
fn resource_limits() {
    let n = 20_000;
    let html = |body: String| format!("Content-Type: text/html\r\n\r\n{body}");
    let fonts: String = (0..n).map(|i| format!("<font size={i}>")).collect();
    let attributes: String = (0..n).map(|i| format!(" a{i}")).collect();
    let nested: String = (0..n)
        .map(|i| format!("Content-Type: multipart/mixed; boundary=b{i}\r\n\r\n--b{i}\r\n"))
        .collect();
    let cases = [
        ("rfc822", "Content-Type: message/rfc822\r\n\r\n".repeat(n)),
        ("multipart", nested),
        (
            "parts",
            format!(
                "Content-Type: multipart/mixed; boundary=b\r\n\r\n{}",
                "--b\r\n".repeat(n * 5)
            ),
        ),
        (
            "digest",
            format!(
                "Content-Type: multipart/digest; boundary=b\r\n\r\n{}",
                "--b\r\n\r\nx\r\n".repeat(n)
            ),
        ),
        ("divs", html("<div>".repeat(n * 5))),
        ("fonts", html(fonts.clone() + &"<p>x".repeat(n))),
        ("misnested", html("<b><i><a href=x><p></b></i>".repeat(n))),
        ("tables", html("<table><tr><td>".repeat(n))),
        ("quotes", html("<blockquote>x".repeat(n))),
        ("attributes", html(format!("<a{attributes}>x"))),
        (
            "css",
            html(format!("<style>{}", "@media x{a:not(".repeat(n))),
        ),
        (
            "style",
            html(format!("<p style=\"{}\">x", "width:calc((".repeat(n))),
        ),
        ("entities", html("&amp".repeat(n * 5))),
        (
            "addresses",
            format!("To: {}\r\n\r\nx", "a@b.example, ".repeat(n)),
        ),
        (
            "words",
            format!("Subject: {}\r\n\r\nx", "=?utf-8?Q?a?= =?".repeat(n)),
        ),
        (
            "quotemarks",
            format!(
                "Content-Type: text/plain; format=flowed\r\n\r\n{}",
                ">".repeat(n * 5)
            ),
        ),
        (
            "ids",
            format!("References: {}\r\n\r\nx", "<a@b> <c".repeat(n)),
        ),
        ("headers", "a: b\r\n".repeat(n * 5)),
    ];
    for (name, raw) in cases {
        let started = std::time::Instant::now();
        let m = parse(raw.as_bytes());
        let took = started.elapsed();
        println!("{name}: {} KB in {took:?}", raw.len() / 1024);
        assert!(took.as_secs() < 30, "{name} took {took:?}");
        assert!(m.html.unwrap_or_default().len() < raw.len() * 20, "{name}");
    }
}

#[test]
fn bulk_mail_says_so() {
    for (header, bulk) in [
        ("Subject: Hi", false),
        ("List-Unsubscribe: <https://x.example/u>", true),
        // No address to use, but a list all the same.
        ("List-Unsubscribe: by post", true),
        ("List-ID: The list <list.x.example>", true),
        ("Precedence: bulk", true),
        ("Precedence:  LIST ", true),
        ("Precedence: junk", true),
        ("Precedence: first-class", false),
        ("List-Id:", false),
        ("X-List-Id: <x>", false),
    ] {
        // Alone, as the sync engine asks for them, and as part of a message.
        assert_eq!(mail(&format!("{header}\n\n")).bulk, bulk, "{header}");
        let whole = format!("From: a@b.example\n{header}\nSubject: x\n\nList-Id: <in.the.text>\n");
        assert_eq!(mail(&whole).bulk, bulk, "{header}");
    }
}
