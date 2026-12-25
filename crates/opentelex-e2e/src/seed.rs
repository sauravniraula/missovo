//! Mail for trying the app by hand: conversations, newsletters with trackers,
//! attachments, several languages and one hostile message.

use mail_builder::MessageBuilder;
use mail_builder::headers::date::Date;
use mail_builder::headers::raw::Raw;

use crate::Server;

pub type Person = (&'static str, &'static str);

pub const ANN: Person = ("Ann Keller", "ann@opentelex.test");
pub const BOB: Person = ("Bob Tran", "bob@opentelex.test");
pub const MEI: Person = ("Mei Lindqvist", "mei@opentelex.test");

pub const HOSTILE_SUBJECT: &str = "Your mailbox is almost full";

const PRINTER: Person = ("Harbour Print Studio", "studio@harbourprint.example");
const HOUR: i64 = 3600;
const DAY: i64 = 24 * HOUR;

/// A message and where it goes.
pub struct Mail {
    pub folder: &'static str,
    pub flags: &'static str,
    pub date: i64,
    pub raw: Vec<u8>,
}

/// Fills the accounts of `ANN`, `BOB` and `MEI`. Dates count back from `now`.
pub fn fill(server: &Server, now: i64) {
    for (_, email) in [ANN, BOB, MEI] {
        let mut mailbox = server.mailbox(email);
        for mail in mail_for(email, now) {
            mailbox
                .append(mail.folder, mail.flags, mail.date, &mail.raw)
                .expect("storing a message");
        }
    }
}

/// Everything `fill` puts into one account, oldest first.
pub fn mail_for(email: &str, now: i64) -> Vec<Mail> {
    let mut all = conversations(email, now);
    if email == ANN.1 {
        all.extend(ann(now));
        all.extend(build_reports(now));
    } else if email == BOB.1 {
        all.push(newsletter(BOB, now - 5 * HOUR));
    } else if email == MEI.1 {
        all.extend(languages(now));
    }
    all.sort_by_key(|m| m.date);
    all
}

struct Line {
    from: Person,
    to: &'static [Person],
    hours_ago: i64,
    text: &'static str,
}

/// Each account gets its own copy: in the inbox, or in Sent for the author.
fn conversations(email: &str, now: i64) -> Vec<Mail> {
    let threads: [(&str, &str, &[Line]); 3] = [
        (
            "flyers",
            "Flyers for the spring market",
            &[
                Line {
                    from: BOB,
                    to: &[ANN, MEI],
                    hours_ago: 74,
                    text: "Hi both,\n\nThe market confirmed our stand for 14 March. Do we want 300 or 500 flyers? The printer needs the file by Friday.\n\nBob",
                },
                Line {
                    from: MEI,
                    to: &[BOB, ANN],
                    hours_ago: 71,
                    text: "500. We ran out by noon last year.\n\nI can finish the layout tomorrow if Ann sends me the opening hours.\n\nMei",
                },
                Line {
                    from: ANN,
                    to: &[MEI, BOB],
                    hours_ago: 70,
                    text: "Open 9 to 17, and until 20 on Saturday.\n\nAnn",
                },
                Line {
                    from: MEI,
                    to: &[ANN, BOB],
                    hours_ago: 26,
                    text: "Layout is done. Ann, could you check the address on the back before I send it off? I need a yes by Thursday 16:00.\n\nMei",
                },
            ],
        ),
        (
            "lunch",
            "Lunch on Friday?",
            &[
                Line {
                    from: BOB,
                    to: &[ANN],
                    hours_ago: 30,
                    text: "The noodle place by the canal is open again. Friday at 12:30?",
                },
                Line {
                    from: ANN,
                    to: &[BOB],
                    hours_ago: 29,
                    text: "Yes! I'll book a table.",
                },
                Line {
                    from: BOB,
                    to: &[ANN],
                    hours_ago: 3,
                    text: "Can we make it 13:00 instead? My dentist appointment moved.",
                },
            ],
        ),
        (
            "keys",
            "Studio keys",
            &[Line {
                from: ANN,
                to: &[MEI],
                hours_ago: 200,
                text: "I left the spare keys with Jonas at the front desk.\n\nAnn",
            }],
        ),
    ];

    let mut mails = Vec::new();
    for (slug, subject, lines) in threads {
        let ids: Vec<String> = (0..lines.len())
            .map(|i| format!("{slug}.{i}@opentelex.test"))
            .collect();
        for (i, line) in lines.iter().enumerate() {
            let sent = line.from.1 == email;
            if !sent && !line.to.iter().any(|to| to.1 == email) {
                continue;
            }
            let date = now - line.hours_ago * HOUR;
            let mut text = line.text.to_owned();
            let mut message = MessageBuilder::new()
                .message_id(ids[i].as_str())
                .date(date)
                .from(line.from)
                .to(line.to.to_vec());
            if let Some(previous) = i.checked_sub(1) {
                let quoted = lines[previous].text.replace('\n', "\n> ");
                text += &format!("\n\n{} wrote:\n> {quoted}\n", lines[previous].from.0);
                message = message
                    .subject(format!("Re: {subject}"))
                    .in_reply_to(ids[previous].as_str())
                    .references(ids[..i].to_vec());
            } else {
                message = message.subject(subject);
            }
            let recent = line.hours_ago < 48;
            mails.push(Mail {
                folder: if sent { "Sent" } else { "INBOX" },
                flags: if sent || !recent { "\\Seen" } else { "" },
                date,
                raw: bytes(message.text_body(text)),
            });
        }
    }
    mails
}

fn ann(now: i64) -> Vec<Mail> {
    let start = |id: &'static str, from: Person, date: i64| {
        MessageBuilder::new()
            .message_id(id)
            .from(from)
            .to(ANN)
            .date(date)
    };
    let invoice = now - 9 * HOUR;
    let chart = now - 2 * DAY;
    let hostile = now - 7 * HOUR;
    let spam = now - 3 * DAY;
    vec![
        newsletter(ANN, now - 4 * HOUR),
        Mail {
            folder: "INBOX",
            flags: "\\Flagged",
            date: invoice,
            raw: bytes(
                start("invoice.2041@harbourprint.example", PRINTER, invoice)
                    .subject("Invoice 2041 for your flyers")
                    .text_body(
                        "Dear Ann,\n\nplease find invoice 2041 attached. The total is 312.40 euros, due on 15 January.\n\nKind regards\nHarbour Print Studio",
                    )
                    .attachment(
                        "application/pdf",
                        "Invoice 2041.pdf",
                        include_bytes!("../assets/invoice.pdf").as_slice(),
                    )
                    .attachment(
                        "text/csv",
                        "Positionen \u{2013} M\u{e4}rz.csv",
                        "item;qty;price\r\nFlyer A5;500;289.00\r\nVersand;1;23.40\r\n".as_bytes(),
                    ),
            ),
        },
        Mail {
            folder: "INBOX",
            flags: "",
            date: chart,
            raw: bytes(
                start("numbers@opentelex.test", BOB, chart)
                    .subject("Visitor numbers")
                    .text_body("The chart is in the HTML part.")
                    .html_body(
                        "<p>Six months of visitors, going the right way:</p><p><img src=\"cid:chart@opentelex.test\" alt=\"Bar chart\"></p>",
                    )
                    .inline(
                        "image/png",
                        "chart@opentelex.test",
                        include_bytes!("../assets/chart.png").as_slice(),
                    ),
            ),
        },
        Mail {
            folder: "INBOX",
            flags: "",
            date: hostile,
            raw: bytes(
                start(
                    "hostile@evil.example",
                    ("Mail Administrator", "admin@evil.example"),
                    hostile,
                )
                .subject(HOSTILE_SUBJECT)
                .html_body(include_str!("../assets/hostile.html")),
            ),
        },
        Mail {
            folder: "Junk",
            flags: "",
            date: spam,
            raw: bytes(
                start(
                    "win@lottery.example",
                    ("Lottery Office", "claims@lottery.example"),
                    spam,
                )
                .subject("You have won 4,500,000")
                .text_body("Send us your bank details to collect your prize."),
            ),
        },
    ]
}

/// Enough routine mail to need more than one page and a backfill.
fn build_reports(now: i64) -> impl Iterator<Item = Mail> {
    (0..120).map(move |i| {
        let date = now - 4 * DAY - i * 11 * HOUR;
        let number = 900 - i;
        let outcome = if i % 9 == 4 { "failed" } else { "passed" };
        Mail {
            folder: "INBOX",
            flags: "\\Seen",
            date,
            raw: bytes(
                MessageBuilder::new()
                    .message_id(format!("build.{number}@ci.example"))
                    .from(("Build Server", "noreply@ci.example"))
                    .to(ANN)
                    .date(date)
                    .subject(format!("[website] Build {number} {outcome}"))
                    .text_body(format!(
                        "Build {number} on branch main {outcome} after {} seconds.\n",
                        40 + i % 37
                    )),
            ),
        }
    })
}

fn newsletter(to: Person, date: i64) -> Mail {
    Mail {
        folder: "INBOX",
        flags: "",
        date,
        raw: bytes(
            MessageBuilder::new()
                .message_id(format!("issue-48.{}@slowcoast.example", to.1.replace('@', ".")))
                .from(("Slow Coast", "letters@slowcoast.example"))
                .to(to)
                .date(date)
                .subject("The last night ferry \u{26f4}\u{fe0f}")
                .header(
                    "List-Unsubscribe",
                    Raw::new(
                        "<https://click.slowcoast.example/unsub/8842>, <mailto:leave@slowcoast.example>",
                    ),
                )
                .header("List-Id", Raw::new("<weekly.slowcoast.example>"))
                .text_body("Issue 48: the last night ferry\n\nRead it at https://slowcoast.example/48\n")
                .html_body(include_str!("../assets/newsletter.html")),
        ),
    }
}

/// Written out by hand, because the point is the encodings.
fn languages(now: i64) -> Vec<Mail> {
    let mail = |hours_ago: i64, headers: &str, body: &[u8]| {
        let date = now - hours_ago * HOUR;
        let head = format!(
            "Date: {}\r\nTo: Mei Lindqvist <mei@opentelex.test>\r\nMIME-Version: 1.0\r\n{headers}\r\n\r\n",
            Date::new(date).to_rfc822()
        );
        Mail {
            folder: "INBOX",
            flags: "",
            date,
            raw: [head.as_bytes(), body, b"\r\n"].concat(),
        }
    };
    vec![
        // ISO-2022-JP: "Tomorrow's meeting" / "See you at 10."
        mail(
            6,
            "Message-ID: <kaigi@example.jp>\r\nFrom: =?ISO-2022-JP?B?GyRCOzNFRBsoQg==?= <yamada@example.jp>\r\nSubject: =?ISO-2022-JP?B?GyRCTEBGfCROMnE1RBsoQg==?=\r\nContent-Type: text/plain; charset=ISO-2022-JP\r\nContent-Transfer-Encoding: 7bit",
            b"\x1b$BL@F|$N2q5D$O\x1b(B10\x1b$B;~$+$i$G$9!#\x1b(B",
        ),
        // Windows-1252, quoted-printable.
        mail(
            12,
            "Message-ID: <gruesse@example.de>\r\nFrom: =?windows-1252?Q?J=FCrgen_Gro=DF?= <juergen@example.de>\r\nSubject: =?windows-1252?Q?Gr=FC=DFe_aus_K=F6ln?=\r\nContent-Type: text/plain; charset=windows-1252\r\nContent-Transfer-Encoding: quoted-printable",
            b"Sch=F6ne Gr=FC=DFe! Das Paket kostet 5 =80 =96 zahlst du?",
        ),
        // Raw UTF-8, right to left.
        mail(
            20,
            "Message-ID: <marhaba@example.org>\r\nFrom: =?UTF-8?B?2YTZitmE2Yk=?= <layla@example.org>\r\nSubject: =?UTF-8?B?2YXZiNi52K8g2KfZhNin2KzYqtmF2KfYuQ==?=\r\nContent-Type: text/plain; charset=UTF-8\r\nContent-Transfer-Encoding: 8bit",
            "\u{645}\u{631}\u{62d}\u{628}\u{627}\u{60c} \u{627}\u{644}\u{627}\u{62c}\u{62a}\u{645}\u{627}\u{639} \u{64a}\u{648}\u{645} \u{627}\u{644}\u{62e}\u{645}\u{64a}\u{633}.".as_bytes(),
        ),
        // Latin-1 bytes without saying so, as old scripts send it.
        mail(
            40,
            "Message-ID: <cafe@example.fr>\r\nFrom: Caisse <caisse@example.fr>\r\nSubject: Votre re\u{e7}u",
            b"Merci de votre visite au caf\xe9.",
        ),
    ]
}

fn bytes(message: MessageBuilder<'_>) -> Vec<u8> {
    message.write_to_vec().expect("writing to memory")
}
