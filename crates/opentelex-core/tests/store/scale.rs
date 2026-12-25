//! Timings on a large mailbox. Run with
//! `cargo test --release --test store scale -- --ignored --nocapture`.

use std::time::{Duration, Instant};

use opentelex_core::MailAccess;
use opentelex_core::models::*;
use opentelex_core::store::*;

use crate::support::*;

const WORDS: [&str; 24] = [
    "meeting", "invoice", "project", "schedule", "budget", "review", "design", "contract",
    "travel", "report", "customer", "launch", "server", "backup", "holiday", "lunch", "ticket",
    "payment", "delivery", "garden", "music", "kitchen", "library", "station",
];

/// Median of several runs.
fn time<T>(name: &str, budget_ms: u64, mut f: impl FnMut() -> T) {
    let mut times: Vec<Duration> = (0..15)
        .map(|_| {
            let start = Instant::now();
            f();
            start.elapsed()
        })
        .collect();
    times.sort();
    println!(
        "{name:44} {:9.2} ms   (slowest {:.2})",
        ms(times[7]),
        ms(times[14])
    );
    assert!(
        times[7] < Duration::from_millis(budget_ms),
        "{name} is too slow"
    );
}

fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}

#[test]
#[ignore = "takes minutes; see the top of the file"]
fn a_large_mailbox() {
    let total: usize = std::env::var("OPENTELEX_MESSAGES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(100_000);
    let (store, m) = setup();
    let other = mailbox(&store, "small@example.com");
    let mut state = 1u64;
    let mut random = |n: usize| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as usize % n
    };

    let start = Instant::now();
    let mut slowest = Duration::ZERO;
    // Newest first, as a sync does it.
    let mut batch = Vec::new();
    for i in (0..total).rev() {
        let id = format!("m{i}");
        let date = 1_600_000_000 + i as i64 * 600;
        let mut message = match random(10) {
            0..4 => mail(&id, date),
            _ => reply(&id, date, &[&format!("m{}", i - random(i.min(50) + 1))]),
        };
        let sender = random(5000);
        message.from = Some(person(
            &format!("Person {sender}"),
            &format!("p{sender}@example.org"),
        ));
        let words: Vec<&str> = (0..120).map(|_| WORDS[random(WORDS.len())]).collect();
        message.text = format!("Hello everyone {} unique{i}", words.join(" "));
        message.html = Some(format!("<p>{}</p>", message.text));
        batch.push((
            i as u32 + 1,
            Flags {
                seen: random(10) != 0,
                flagged: random(100) == 0,
            },
            message,
        ));
        if batch.len() == 500 || i == 0 {
            let folder = if (i / 500) % 4 == 0 {
                m.archive
            } else {
                m.inbox
            };
            let one = Instant::now();
            store.insert_messages(folder, &batch).unwrap();
            slowest = slowest.max(one.elapsed());
            batch.clear();
        }
    }
    for i in 0..20 {
        put(
            &store,
            other.inbox,
            i + 1,
            mail(&format!("small{i}"), i as i64),
        );
    }
    let took = start.elapsed();
    let megabytes = std::fs::metadata(store.path()).unwrap().len() / 1_000_000;
    println!(
        "{total} messages, {} threads, {megabytes} MB, stored in {:.1} s ({:.0}/s), slowest batch of 500 {:.0} ms",
        store.count("threads"),
        took.as_secs_f64(),
        total as f64 / took.as_secs_f64(),
        ms(slowest)
    );

    let run = |query: &ThreadQuery| store.threads(query).unwrap();
    let inbox = ThreadQuery::default();
    let all = ThreadQuery {
        view: View::All,
        ..Default::default()
    };
    let search = |text: &str| ThreadQuery {
        search: Some(text.into()),
        ..all.clone()
    };

    time("list inbox, first page", 50, || run(&inbox));
    let deep = {
        let mut query = ThreadQuery {
            limit: 200,
            ..inbox.clone()
        };
        for _ in 0..40 {
            query.cursor = run(&query).next_cursor;
        }
        query
    };
    time("list inbox, page 41 of 200", 50, || run(&deep));
    time("list all, unread only", 50, || {
        run(&ThreadQuery {
            unread_only: true,
            ..all.clone()
        })
    });
    let small = ThreadQuery {
        account_id: Some(other.account),
        ..all.clone()
    };
    assert_eq!(run(&small).items.len(), 20);
    time("list a small, old account", 100, || run(&small));
    time("list a category nothing has", 100, || {
        run(&ThreadQuery {
            category: Some("updates".into()),
            ..inbox.clone()
        })
    });
    time("folders with unread counts", 100, || {
        store.folders().unwrap()
    });
    time("uncategorised", 50, || store.uncategorised(50).unwrap());
    let id = run(&inbox).items[0].id;
    time("open a thread", 50, || store.thread(id).unwrap());

    assert_eq!(run(&search("unique777")).items.len(), 50);
    time("search, one rare word", 50, || {
        run(&search("\"unique777\""))
    });
    time("search, prefix of a rare word", 100, || {
        run(&search("unique77"))
    });
    time("search, two common words", 1000, || {
        run(&search("invoice garden"))
    });
    time("search, word in every message", 1000, || {
        run(&search("hello"))
    });
    time("search, one letter", 1000, || run(&search("h")));
    time("search, sender", 200, || {
        run(&search("from:p42@example.org"))
    });
    time("search, attachments (none)", 1000, || {
        run(&search("has:attachment"))
    });
    time("search, before the first mail", 1000, || {
        run(&search("before:2001-01-01"))
    });
    time("contacts", 100, || {
        store.search_contacts("person 42", 10).unwrap()
    });
    time("change counter", 5, || store.change_counter().unwrap());

    let page: Vec<i64> = ids(&run(&ThreadQuery {
        limit: 200,
        ..inbox.clone()
    }));
    let start = Instant::now();
    store.apply(&page, &ThreadAction::Archive).unwrap();
    println!("archive 200 threads {:33.2} ms", ms(start.elapsed()));
    let flags = store.uids(m.inbox).unwrap();
    time("sync flags, nothing changed", 1000, || {
        store.sync_flags(m.inbox, &flags).unwrap()
    });
    let start = Instant::now();
    store.remove_account(m.account).unwrap();
    println!(
        "remove the account {:34.1} s",
        start.elapsed().as_secs_f64()
    );
}
