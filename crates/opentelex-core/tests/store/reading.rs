//! Lists, pages, summaries, categories, snippets and contacts.

use opentelex_core::models::*;
use opentelex_core::store::*;
use opentelex_core::{Error, MailAccess};

use crate::support::*;

#[test]
fn pages_stay_put_when_mail_arrives() {
    let (store, m) = setup();
    // Several share a date, so the order needs a tie-break.
    for i in 0..25 {
        put(
            &store,
            m.inbox,
            i + 1,
            mail(&format!("m{i}"), 100 + i as i64 / 4),
        );
    }
    let everything = store.list(View::Inbox);
    let mut query = ThreadQuery {
        limit: 10,
        ..Default::default()
    };
    let first = store.threads(&query).unwrap();
    let mut seen = ids(&first);
    query.cursor = first.next_cursor;
    // New mail, and an answer that lifts an old thread to the top.
    put(&store, m.inbox, 90, mail("new", 1000));
    put(&store, m.inbox, 91, reply("again", 1001, &["m24"]));
    while query.cursor.is_some() {
        let page = store.threads(&query).unwrap();
        seen.extend(ids(&page));
        query.cursor = page.next_cursor;
    }
    assert_eq!(seen, everything);

    for bad in ["", "x", "1", "1.x", "1.2.3"] {
        let query = ThreadQuery {
            cursor: Some(bad.into()),
            ..Default::default()
        };
        assert!(
            matches!(store.threads(&query), Err(Error::Invalid(_))),
            "{bad:?}"
        );
    }
}

#[test]
fn page_sizes() {
    let (store, m) = setup();
    let batch: Vec<_> = (1..=250)
        .map(|i| (i, UNREAD, mail(&format!("m{i}"), i as i64)))
        .collect();
    store.insert_messages(m.inbox, &batch).unwrap();
    for (limit, expected) in [(0, 50), (7, 7), (200, 200), (5000, 200)] {
        let page = store
            .threads(&ThreadQuery {
                limit,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(page.items.len(), expected);
        assert!(page.next_cursor.is_some());
    }
    store.retain_folders(1, &["Sent".into()]).unwrap();
    let page = store.threads(&ThreadQuery::default()).unwrap();
    assert!(page.items.is_empty() && page.next_cursor.is_none());
}

#[test]
fn a_full_last_page_has_no_cursor() {
    let (store, m) = setup();
    put(&store, m.inbox, 1, mail("a", 1));
    put(&store, m.inbox, 2, mail("b", 2));
    let page = store
        .threads(&ThreadQuery {
            limit: 2,
            ..Default::default()
        })
        .unwrap();
    assert_eq!((page.items.len(), page.next_cursor), (2, None));
}

#[test]
fn filters() {
    let (store, a) = setup();
    let b = mailbox(&store, "other@example.com");
    let first = put(&store, a.inbox, 1, mail("a", 1));
    let second = put_flagged(&store, b.inbox, 1, READ, mail("b", 2));
    let third = put(&store, b.work, 1, mail("c", 3));
    store.set_category(first, "updates", None).unwrap();
    let list = |query: ThreadQuery| ids(&store.threads(&query).unwrap());
    let all = || ThreadQuery {
        view: View::All,
        ..Default::default()
    };
    assert_eq!(list(all()), [third, second, first]);
    assert_eq!(
        list(ThreadQuery {
            account_id: Some(b.account),
            ..all()
        }),
        [third, second]
    );
    assert_eq!(
        list(ThreadQuery {
            unread_only: true,
            ..all()
        }),
        [third, first]
    );
    assert_eq!(
        list(ThreadQuery {
            category: Some("updates".into()),
            ..all()
        }),
        [first]
    );
    // The folder wins over the view.
    assert_eq!(
        list(ThreadQuery {
            folder_id: Some(b.work),
            view: View::Inbox,
            ..all()
        }),
        [third]
    );
}

#[test]
fn a_summary_describes_the_thread() {
    let (store, m) = setup();
    let cc = vec![person("Cleo", "cleo@example.org")];
    let first = ParsedMessage {
        subject: "Plans".into(),
        cc,
        ..mail("a", 1)
    };
    let thread = put_flagged(&store, m.inbox, 1, READ, first);
    put_flagged(&store, m.sent, 1, READ, own(reply("b", 2, &["a"])));
    let last = ParsedMessage {
        subject: "Re: Plans".into(),
        from: Some(person("Bob", "bob@example.org")),
        html: Some("<p>x</p>".into()),
        unsubscribe: Some("https://x.test/u".into()),
        remote_images: 2,
        reply_to: vec![person("", "list@example.org")],
        text: "Sounds good.\n\nOn Monday, Ann wrote:\n> long quote".into(),
        ..reply("c", 3, &["b"])
    };
    put(&store, m.inbox, 2, last);

    let ThreadDetail {
        thread: summary,
        messages,
        ..
    } = store.thread(thread).unwrap();
    assert_eq!(
        (summary.subject.as_str(), summary.snippet.as_str()),
        ("Plans", "Sounds good.")
    );
    assert_eq!(
        (summary.date, summary.message_count, summary.unread),
        (3, 3, true)
    );
    let people: Vec<_> = summary
        .participants
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(people, ["Ann", "Me", "Bob"]);
    assert_eq!(
        messages.iter().map(|m| m.outgoing).collect::<Vec<_>>(),
        [false, true, false]
    );
    assert_eq!(messages[0].cc[0].email, "cleo@example.org");
    assert_eq!(
        (messages[2].remote_images, messages[2].reply_to.len()),
        (2, 1)
    );
    assert_eq!(messages[2].html.as_deref(), Some("<p>x</p>"));
    assert_eq!(messages[2].unsubscribe.as_deref(), Some("https://x.test/u"));
    assert!(matches!(store.thread(999), Err(Error::NotFound(_))));
    assert!(matches!(store.message(999), Err(Error::NotFound(_))));

    // Mail only the user wrote is listed by whom it went to.
    let sent = put_flagged(&store, m.sent, 2, READ, own(mail("s", 9)));
    assert_eq!(
        store.thread(sent).unwrap().thread.participants[0].name,
        "Ann"
    );
}

#[test]
fn summaries_go_stale() {
    let (store, m) = setup();
    let thread = put(&store, m.inbox, 5, mail("a", 10));
    assert!(store.thread(thread).unwrap().summary.is_none());
    let summary = ThreadSummaryAi {
        gist: "Gist".into(),
        points: vec!["One".into()],
        actions: vec![ActionItem {
            text: "Do".into(),
            owner: None,
            due: Some("Friday".into()),
        }],
        created_at: 11,
        stale: false,
    };
    store.set_summary(thread, &summary).unwrap();
    let stale = || store.thread(thread).unwrap().summary.unwrap().stale;
    assert!(!stale());
    assert_eq!(
        store.thread(thread).unwrap().thread.gist.as_deref(),
        Some("Gist")
    );
    put(&store, m.inbox, 2, reply("older", 5, &["a"]));
    put(&store, m.archive, 1, mail("a", 10));
    assert!(!stale(), "older mail and other copies change nothing");
    put(&store, m.inbox, 6, reply("newer", 12, &["a"]));
    assert!(stale());
    store
        .set_summary(
            thread,
            &ThreadSummaryAi {
                stale: true,
                ..summary.clone()
            },
        )
        .unwrap();
    assert!(!stale());
    assert!(matches!(
        store.set_summary(999, &summary),
        Err(Error::NotFound(_))
    ));
}

#[test]
fn categories() {
    let (store, m) = setup();
    let first = put(&store, m.inbox, 1, mail("a", 1));
    let second = put(&store, m.inbox, 2, mail("b", 2));
    let archived = put(&store, m.archive, 3, mail("c", 3));
    let open = |limit| {
        store
            .uncategorised(limit)
            .unwrap()
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(open(10), [second, first]);
    assert_eq!(open(1), [second]);
    store
        .set_category(second, "updates", Some("A gist"))
        .unwrap();
    store.set_category(archived, "personal", None).unwrap();
    assert_eq!(open(10), [first]);
    // No gist this time keeps the old one, and the thread stays where it is.
    store.set_category(second, "important", None).unwrap();
    let thread = store.thread(second).unwrap().thread;
    assert_eq!(
        (thread.category.as_deref(), thread.gist.as_deref()),
        (Some("important"), Some("A gist"))
    );
    assert_eq!(store.list(View::Inbox), [second, first]);
    // It survives new mail.
    put(&store, m.inbox, 4, reply("d", 4, &["b"]));
    assert_eq!(
        store.thread(second).unwrap().thread.category.as_deref(),
        Some("important")
    );
    assert!(matches!(
        store.set_category(first, "junk", None),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        store.set_category(999, "updates", None),
        Err(Error::NotFound(_))
    ));
}

#[test]
fn snippets() {
    let (store, m) = setup();
    let mut uid = 0;
    let mut snippet = |text: &str| {
        uid += 1;
        let thread = put(
            &store,
            m.inbox,
            uid,
            ParsedMessage {
                text: text.into(),
                ..mail(&uid.to_string(), 1)
            },
        );
        store.thread(thread).unwrap().thread.snippet
    };
    assert_eq!(
        snippet("  Hello \r\n\t there,\u{a0}you\n"),
        "Hello there, you"
    );
    assert_eq!(snippet("> quoted\nMine\n>> more\nToo"), "Mine Too");
    assert_eq!(
        snippet("Yes\n\nOn Mon, Ann\n<ann@x.org> wrote:\n\n> No?"),
        "Yes"
    );
    assert_eq!(
        snippet("See my notes:\n> first point\nAgreed"),
        "See my notes: Agreed"
    );
    assert_eq!(snippet("Bye\n-- \nAnn, Director"), "Bye");
    assert_eq!(
        snippet("Sale\u{200c}\u{a0}\u{200c}\u{a0}\u{34f} now\u{feff}"),
        "Sale now"
    );
    assert_eq!(snippet(""), "");
    assert_eq!(snippet(&"\u{1f600}".repeat(500)).chars().count(), 200);
    let long = snippet(&"wörd ".repeat(100));
    assert!(
        (190..=200).contains(&long.chars().count()) && long.ends_with("wörd"),
        "{long}"
    );
}

#[test]
fn contacts() {
    let (store, m) = setup();
    let from = |name: &str, email: &str, date| ParsedMessage {
        from: Some(person(name, email)),
        ..mail(&format!("{email}{date}"), date)
    };
    let to = |email: &str, date| ParsedMessage {
        to: vec![person("", email), person("", &email.to_uppercase())],
        ..own(mail(&format!("to {email}{date}"), date))
    };
    put(&store, m.inbox, 1, from("Zoe Often", "zoe@example.org", 1));
    put(
        &store,
        m.inbox,
        2,
        from("Recent Reader", "recent@example.org", 50),
    );
    put(
        &store,
        m.inbox,
        3,
        from("Old Reader", "old@example.org", 40),
    );
    put(&store, m.sent, 1, to("zoe@example.org", 2));
    put(&store, m.sent, 2, to("zoe@example.org", 3));
    put(&store, m.sent, 3, to("rare@example.org", 4));
    put(&store, m.spam, 1, from("Eve", "eve@evil.test", 99));
    // Copies, and the same mail synced again, do not count twice.
    put(&store, m.archive, 1, to("rare@example.org", 4));
    store.reset_folder(m.archive).unwrap();
    store
        .insert_messages(m.archive, &[(1, READ, to("rare@example.org", 4))])
        .unwrap();

    let find = |query: &str| -> Vec<String> {
        store
            .search_contacts(query, 10)
            .unwrap()
            .into_iter()
            .map(|a| a.email)
            .collect()
    };
    let all = [
        "zoe@example.org",
        "rare@example.org",
        "recent@example.org",
        "old@example.org",
    ];
    assert_eq!(find(""), all);
    assert_eq!(find("reader"), ["recent@example.org", "old@example.org"]);
    assert_eq!(find("OLD read"), ["old@example.org"]);
    assert!(find("100%").is_empty() && find("' OR 1=1 --").is_empty());
    assert_eq!(
        store.search_contacts("zoe", 10).unwrap()[0].name,
        "Zoe Often"
    );
    assert_eq!(store.search_contacts("", 2).unwrap().len(), 2);
    assert!(store.search_contacts("", 0).unwrap().is_empty());
    let other = mailbox(&store, "other@example.com");
    put(
        &store,
        other.inbox,
        1,
        from("Zoe New", "zoe@example.org", 60),
    );
    let zoe = store.search_contacts("zoe", 10).unwrap();
    assert_eq!((zoe.len(), zoe[0].name.as_str()), (1, "Zoe New"));
}

#[test]
fn a_date_in_the_future_counts_as_now() {
    let (store, m) = setup();
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs() as i64;
    let pinned = put(&store, m.inbox, 1, mail("a", 4_102_444_800));
    let date = store.thread(pinned).unwrap().messages[0].date;
    assert!((now..now + 60).contains(&date), "{date}");
    // Copies stay one message although they are stored at different times.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    put(&store, m.archive, 1, mail("a", 4_102_444_800));
    assert_eq!(store.thread(pinned).unwrap().messages.len(), 1);
    let next = put(&store, m.inbox, 2, mail("b", now + 30));
    assert_eq!(store.list(View::Inbox), [next, pinned]);
}
