//! An IMAP server that keeps its mail in memory and misbehaves on request,
//! and an SMTP server that takes everything.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

pub const FULL: &str =
    "IMAP4rev1 AUTH=PLAIN SASL-IR IDLE MOVE UIDPLUS CONDSTORE SPECIAL-USE LIST-EXTENDED";

#[derive(Clone)]
pub struct Mail {
    pub raw: Vec<u8>,
    pub flags: BTreeSet<String>,
    pub labels: Vec<&'static str>,
    pub modseq: u64,
    /// What RFC822.SIZE claims, when that is a lie.
    pub size: Option<u64>,
}

pub struct Mailbox {
    pub attrs: &'static str,
    pub validity: u32,
    pub next: u32,
    pub mail: BTreeMap<u32, Mail>,
}

#[derive(Clone)]
pub enum Fault {
    /// Close without a word, before the command takes effect.
    Drop,
    /// Carry it out, then close before saying so.
    DropAfter,
    /// Close in the middle of the reply.
    Cut,
    Hang,
    Say(&'static str),
    /// Answer a FETCH for the first half of the messages, then say this.
    Half(&'static str),
}

pub struct World {
    pub caps: String,
    pub password: String,
    pub boxes: BTreeMap<String, Mailbox>,
    /// (text the command must contain, what happens, how many times).
    pub faults: Vec<(String, Fault, usize)>,
    pub log: Vec<String>,
    pub connections: usize,
    /// A message no FETCH will ever return.
    pub cursed: Option<u32>,
    /// Never says which UID an appended message got.
    pub hides_append_uid: bool,
    half: Option<&'static str>,
    modseq: u64,
}

pub fn mail(id: &str, subject: &str) -> Vec<u8> {
    format!(
        "From: Ann <ann@example.org>\r\nTo: me@example.org\r\nSubject: {subject}\r\n\
         Date: Mon, 5 Jan 2026 10:00:00 +0000\r\nMessage-ID: <{id}@example.org>\r\n\r\nBody of {subject}\r\n"
    )
    .into_bytes()
}

impl World {
    pub fn add_box(&mut self, name: &str, attrs: &'static str) {
        self.boxes.insert(
            name.into(),
            Mailbox {
                attrs,
                validity: 1000,
                next: 1,
                mail: BTreeMap::new(),
            },
        );
    }
    pub fn put(&mut self, name: &str, raw: Vec<u8>, flags: &[&str]) -> u32 {
        self.modseq += 1;
        let modseq = self.modseq;
        let mailbox = self.boxes.get_mut(name).unwrap();
        let uid = mailbox.next;
        mailbox.next += 1;
        let flags = flags.iter().map(|f| (*f).to_owned()).collect();
        mailbox.mail.insert(
            uid,
            Mail {
                raw,
                flags,
                labels: vec![],
                modseq,
                size: None,
            },
        );
        uid
    }
    pub fn flag(&mut self, name: &str, uid: u32, flag: &str, on: bool) {
        self.modseq += 1;
        let modseq = self.modseq;
        let mail = self
            .boxes
            .get_mut(name)
            .unwrap()
            .mail
            .get_mut(&uid)
            .unwrap();
        if on {
            mail.flags.insert(flag.into());
        } else {
            mail.flags.remove(flag);
        }
        mail.modseq = modseq;
    }
    pub fn mail(&self, name: &str) -> &BTreeMap<u32, Mail> {
        &self.boxes[name].mail
    }
    pub fn fault(&mut self, on: &str, fault: Fault, times: usize) {
        self.faults.push((on.into(), fault, times));
    }
    fn take_fault(&mut self, line: &str) -> Option<Fault> {
        let hit = self
            .faults
            .iter_mut()
            .find(|(on, _, n)| *n > 0 && line.contains(on.as_str()))?;
        hit.2 -= 1;
        Some(hit.1.clone())
    }
    /// Gmail keeps one message under several labels. Taking the last one away
    /// archives it; only the trash is outside All Mail.
    fn gmail_left(&mut self, name: &str, raw: &[u8], trashed: bool) {
        const ALL: &str = "[Gmail]/All Mail";
        if name == ALL || !self.boxes.contains_key(ALL) {
            return;
        }
        let all = &mut self.boxes.get_mut(ALL).unwrap().mail;
        for mail in all.values_mut().filter(|m| m.raw == raw) {
            mail.labels.clear();
        }
        if trashed {
            all.retain(|_, m| m.raw != raw);
        }
    }
    /// The text of every message in a folder.
    pub fn texts(&self, name: &str) -> Vec<String> {
        let mail = self.mail(name).values();
        mail.map(|m| opentelex_mime::parse(&m.raw).text).collect()
    }
    /// Logged commands containing `text`.
    pub fn count(&self, text: &str) -> usize {
        self.log.iter().filter(|l| l.contains(text)).count()
    }
}

pub struct Fake {
    pub world: Arc<Mutex<World>>,
    pub port: u16,
    task: JoinHandle<()>,
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Fake {
    pub async fn start(caps: &str) -> Fake {
        let mut world = World {
            caps: caps.into(),
            password: "secret".into(),
            boxes: BTreeMap::new(),
            faults: vec![],
            log: vec![],
            connections: 0,
            cursed: None,
            hides_append_uid: false,
            half: None,
            modseq: 1,
        };
        world.add_box("INBOX", "");
        world.add_box("Archive", "\\Archive");
        world.add_box("Sent", "\\Sent");
        world.add_box("Trash", "\\Trash");
        let world = Arc::new(Mutex::new(world));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let shared = world.clone();
        let task = tokio::spawn(async move {
            // Aborting this task ends the connections with it.
            let mut open = tokio::task::JoinSet::new();
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                shared.lock().unwrap().connections += 1;
                open.spawn(serve(stream, shared.clone()));
            }
        });
        Fake { world, port, task }
    }
    pub fn lock(&self) -> MutexGuard<'_, World> {
        self.world.lock().unwrap()
    }
}

struct Conn {
    read: BufReader<OwnedReadHalf>,
    write: OwnedWriteHalf,
    world: Arc<Mutex<World>>,
}

/// None ends the connection.
async fn serve(stream: TcpStream, world: Arc<Mutex<World>>) -> Option<()> {
    let (read, write) = stream.into_split();
    let mut c = Conn {
        read: BufReader::new(read),
        write,
        world,
    };
    c.say("* OK ready\r\n").await?;
    let mut selected = String::new();
    loop {
        let mut line = c.line().await?;
        let mut literal = Vec::new();
        while let Some(size) = line
            .strip_suffix('}')
            .and_then(|l| l.rsplit_once('{')?.1.parse::<usize>().ok())
        {
            c.say("+ go\r\n").await?;
            literal = vec![0; size];
            c.read.read_exact(&mut literal).await.ok()?;
            line.push(' ');
            line.push_str(&c.line().await?);
        }
        let (tag, command) = line.split_once(' ')?;
        let fault = {
            let mut world = c.world.lock().unwrap();
            world.log.push(command.to_owned());
            world.take_fault(command)
        };
        match &fault {
            Some(Fault::Drop) => return None,
            Some(Fault::Hang) => std::future::pending::<()>().await,
            Some(Fault::Say(text)) => {
                c.say(&format!("{tag} {text}\r\n")).await?;
                continue;
            }
            _ => {}
        }
        if command == "IDLE" {
            if let Some(Fault::Cut) = fault {
                // The connection died without anyone noticing.
                c.say("+ idling\r\n").await?;
                std::future::pending::<()>().await;
            }
            c.idle(tag, &selected).await?;
            continue;
        }
        if command.starts_with("AUTHENTICATE") {
            c.authenticate(tag, command).await?;
            continue;
        }
        if let Some(Fault::Half(end)) = fault {
            c.world.lock().unwrap().half = Some(end);
        }
        let reply = c
            .world
            .lock()
            .unwrap()
            .answer(tag, command, literal, &mut selected);
        match fault {
            Some(Fault::DropAfter) => return None,
            Some(Fault::Cut) => {
                c.write.write_all(&reply[..reply.len() / 2]).await.ok()?;
                c.write.flush().await.ok()?;
                return None;
            }
            _ => c.write.write_all(&reply).await.ok()?,
        }
        if command == "LOGOUT" {
            return None;
        }
    }
}

impl Conn {
    async fn say(&mut self, text: &str) -> Option<()> {
        self.write.write_all(text.as_bytes()).await.ok()
    }
    async fn line(&mut self) -> Option<String> {
        let mut line = String::new();
        let n = self.read.read_line(&mut line).await.ok()?;
        (n > 0).then(|| line.trim_end_matches(['\r', '\n']).to_owned())
    }
    async fn authenticate(&mut self, tag: &str, command: &str) -> Option<()> {
        let mut words = command.split(' ').skip(1);
        let mechanism = words.next()?;
        let blob = match words.next() {
            Some(blob) => blob.to_owned(),
            None => {
                self.say("+ \r\n").await?;
                self.line().await?
            }
        };
        let text = String::from_utf8(BASE64_STANDARD.decode(blob).ok()?).ok()?;
        let password = self.world.lock().unwrap().password.clone();
        let good = match mechanism {
            "PLAIN" => text == format!("\0me@example.org\0{password}"),
            _ => text == format!("user=me@example.org\x01auth=Bearer {password}\x01\x01"),
        };
        if good {
            return self.say(&format!("{tag} OK in\r\n")).await;
        }
        if mechanism == "XOAUTH2" {
            self.say("+ eyJzdGF0dXMiOiI0MDAifQ==\r\n").await?;
            assert_eq!(self.line().await?, "");
        }
        self.say(&format!(
            "{tag} NO [AUTHENTICATIONFAILED] Invalid credentials\r\n"
        ))
        .await
    }
    async fn idle(&mut self, tag: &str, selected: &str) -> Option<()> {
        self.say("+ idling\r\n").await?;
        let look = |w: &Arc<Mutex<World>>| {
            let world = w.lock().unwrap();
            (world.boxes[selected].mail.len(), world.modseq)
        };
        let mut before = look(&self.world);
        loop {
            tokio::select! {
                line = self.line() => {
                    assert_eq!(line?, "DONE");
                    return self.say(&format!("{tag} OK done\r\n")).await;
                }
                _ = tokio::time::sleep(Duration::from_millis(10)) => {}
            }
            let now = look(&self.world);
            if now != before {
                before = now;
                self.say(&format!("* {} EXISTS\r\n* 1 FETCH (FLAGS ())\r\n", now.0))
                    .await?;
            }
        }
    }
}

fn unquote(word: &str) -> String {
    word.trim_matches('"')
        .replace("\\\"", "\"")
        .replace("\\\\", "\\")
}

fn in_set(set: &str, uid: u32, last: u32) -> bool {
    let number = |s: &str| if s == "*" { last } else { s.parse().unwrap() };
    set.split(',').any(|r| {
        let (a, b) = r.split_once(':').unwrap_or((r, r));
        let (a, b) = (number(a), number(b));
        (a.min(b)..=a.max(b)).contains(&uid)
    })
}

impl World {
    fn answer(
        &mut self,
        tag: &str,
        command: &str,
        literal: Vec<u8>,
        selected: &mut String,
    ) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new();
        let mut say = |s: String| out.extend_from_slice(format!("{s}\r\n").as_bytes());
        let ok = format!("{tag} OK done");
        let command = command.replace("(CONDSTORE)", "").trim_end().to_owned();
        let words: Vec<&str> = command.split(' ').collect();
        let current = selected.clone();
        let uids = |world: &World, set: &str| -> Vec<u32> {
            let mail = &world.boxes[&current].mail;
            let last = mail.keys().last().copied().unwrap_or(0);
            mail.keys()
                .copied()
                .filter(|u| in_set(set, *u, last))
                .collect()
        };
        match words.as_slice() {
            ["CAPABILITY"] => {
                say(format!("* CAPABILITY {}", self.caps));
                say(ok);
            }
            ["LOGIN", user, password] => {
                let good = unquote(user) == "me@example.org" && unquote(password) == self.password;
                say(if good {
                    ok
                } else {
                    format!("{tag} NO [AUTHENTICATIONFAILED] Invalid credentials")
                });
            }
            ["LIST", ..] => {
                for (name, mailbox) in &self.boxes {
                    say(format!("* LIST ({}) \"/\" \"{name}\"", mailbox.attrs));
                }
                say(ok);
            }
            ["SELECT", ..] => {
                let name = unquote(command.split_once(' ').unwrap().1);
                let Some(mailbox) = self.boxes.get(&name) else {
                    say(format!("{tag} NO [NONEXISTENT] no such mailbox"));
                    return out;
                };
                *selected = name;
                say(format!("* {} EXISTS", mailbox.mail.len()));
                say(format!("* OK [UIDVALIDITY {}] fine", mailbox.validity));
                say(format!("* OK [UIDNEXT {}] fine", mailbox.next));
                if self.caps.contains("CONDSTORE") {
                    let highest = mailbox.mail.values().map(|m| m.modseq).max().unwrap_or(1);
                    say(format!("* OK [HIGHESTMODSEQ {highest}] fine"));
                }
                say(ok);
            }
            ["CREATE", name] => {
                self.add_box(&unquote(name), "");
                say(ok);
            }
            ["APPEND", name, ..] => {
                let name = unquote(name);
                if self.boxes.contains_key(&name) {
                    let flags = command.split_once('(').unwrap().1;
                    let flags: Vec<&str> = flags.split_once(')').unwrap().0.split(' ').collect();
                    if name == "[Gmail]/Drafts" {
                        let all = self.put("[Gmail]/All Mail", literal.clone(), &flags);
                        let all_mail = self.boxes.get_mut("[Gmail]/All Mail").unwrap();
                        all_mail.mail.get_mut(&all).unwrap().labels = vec!["\\Draft"];
                    }
                    let uid = self.put(&name, literal, &flags);
                    let validity = self.boxes[&name].validity;
                    say(if self.caps.contains("UIDPLUS") && !self.hides_append_uid {
                        format!("{tag} OK [APPENDUID {validity} {uid}] done")
                    } else {
                        ok
                    });
                } else {
                    say(format!("{tag} NO [TRYCREATE] no such mailbox"));
                }
            }
            ["UID", "SEARCH", rest @ ..] => {
                let mut found = uids(self, "1:*");
                let mail = self.mail(&current);
                let mut rest = rest.iter();
                while let Some(word) = rest.next() {
                    match *word {
                        "ALL" => {}
                        "UNDELETED" => found.retain(|u| !mail[u].flags.contains("\\Deleted")),
                        "DELETED" => found.retain(|u| mail[u].flags.contains("\\Deleted")),
                        "UNDRAFT" => found.retain(|u| !mail[u].flags.contains("\\Draft")),
                        "UID" => {
                            let set = *rest.next().unwrap();
                            let last = mail.keys().last().copied().unwrap_or(0);
                            found.retain(|u| in_set(set, *u, last));
                        }
                        "HEADER" => {
                            let id = unquote(rest.nth(1).unwrap());
                            found.retain(|u| String::from_utf8_lossy(&mail[u].raw).contains(&id));
                        }
                        "NOT" => {
                            assert_eq!(*rest.next().unwrap(), "X-GM-LABELS");
                            let label = unquote(rest.next().unwrap());
                            found.retain(|u| !mail[u].labels.contains(&label.as_str()));
                        }
                        other => panic!("unexpected search key {other}"),
                    }
                }
                let list: Vec<String> = found.iter().map(u32::to_string).collect();
                say(format!("* SEARCH {}", list.join(" ")).trim_end().to_owned());
                say(ok);
            }
            ["UID", "FETCH", set, what @ ..] => {
                let what = what.join(" ");
                let since = what
                    .split_once("CHANGEDSINCE ")
                    .map(|(_, n)| n.trim_end_matches(')').parse().unwrap());
                let mut end = ok;
                let mut list = uids(self, set);
                if let Some(text) = self.half.take() {
                    list.truncate(list.len() / 2);
                    end = format!("{tag} {text}");
                }
                if self.cursed.is_some_and(|c| list.contains(&c)) {
                    list.retain(|u| Some(*u) != self.cursed);
                    end = format!("{tag} NO some messages could not be fetched");
                }
                for (n, uid) in list.into_iter().enumerate() {
                    let mail = &self.boxes[&current].mail[&uid];
                    if since.is_some_and(|s: u64| mail.modseq <= s) {
                        continue;
                    }
                    let flags: Vec<&str> = mail.flags.iter().map(String::as_str).collect();
                    let size = mail.size.unwrap_or(mail.raw.len() as u64);
                    let mut line = format!(
                        "* {} FETCH (UID {uid} FLAGS ({}) RFC822.SIZE {size}",
                        n + 1,
                        flags.join(" ")
                    );
                    let head = mail
                        .raw
                        .windows(4)
                        .position(|w| w == b"\r\n\r\n")
                        .map_or(0, |p| p + 4);
                    let piece = what.split_once("BODY.PEEK[]<").map(|(_, range)| {
                        let (from, size) =
                            range.split_once('>').unwrap().0.split_once('.').unwrap();
                        let from = from.parse::<usize>().unwrap().min(mail.raw.len());
                        let to = (from + size.parse::<usize>().unwrap()).min(mail.raw.len());
                        &mail.raw[from..to]
                    });
                    let body = if let Some(piece) = piece {
                        Some(("", piece))
                    } else if what.contains("BODY.PEEK[]") {
                        Some(("", &mail.raw[..]))
                    } else if what.contains("HEADER.FIELDS") {
                        Some(("HEADER.FIELDS (MESSAGE-ID)", &mail.raw[..head]))
                    } else if what.contains("BODY.PEEK[HEADER]") {
                        Some(("HEADER", &mail.raw[..head]))
                    } else if what.contains("BODY.PEEK[1]") {
                        Some(("1", &mail.raw[head..(head + 100).min(mail.raw.len())]))
                    } else {
                        None
                    };
                    if what.contains("BODYSTRUCTURE") {
                        line.push_str(
                            " BODYSTRUCTURE (\"TEXT\" \"PLAIN\" NIL NIL NIL \"7BIT\" 9 1)",
                        );
                    }
                    if let Some((section, data)) = body {
                        let partial = if section == "1" { "<0>" } else { "" };
                        line.push_str(&format!(" BODY[{section}]{partial} {{{}}}\r\n", data.len()));
                        out.extend_from_slice(line.as_bytes());
                        out.extend_from_slice(data);
                        out.extend_from_slice(b")\r\n");
                    } else {
                        out.extend_from_slice(format!("{line})\r\n").as_bytes());
                    }
                }
                out.extend_from_slice(format!("{end}\r\n").as_bytes());
            }
            ["UID", "STORE", set, sign, flag] => {
                for uid in uids(self, set) {
                    self.flag(
                        &current,
                        uid,
                        flag.trim_matches(['(', ')']),
                        sign.starts_with('+'),
                    );
                }
                say(ok);
            }
            ["UID", verb @ ("COPY" | "MOVE"), set, to] => {
                let to = unquote(to);
                let from = uids(self, set);
                let mut new = Vec::new();
                for uid in &from {
                    let mail = self.boxes[&current].mail[uid].clone();
                    let flags: Vec<&str> = mail.flags.iter().map(String::as_str).collect();
                    new.push(self.put(&to, mail.raw.clone(), &flags).to_string());
                    if *verb == "MOVE" {
                        self.gmail_left(&current, &mail.raw, to == "[Gmail]/Trash");
                        self.boxes.get_mut(&current).unwrap().mail.remove(uid);
                        say("* 1 EXPUNGE".into());
                    }
                }
                let from: Vec<String> = from.iter().map(u32::to_string).collect();
                if self.caps.contains("UIDPLUS") && !from.is_empty() {
                    say(format!(
                        "{tag} OK [COPYUID 1000 {} {}] done",
                        from.join(","),
                        new.join(",")
                    ));
                } else {
                    say(ok);
                }
            }
            ["UID", "EXPUNGE", set] => {
                for uid in uids(self, set) {
                    let mail = &mut self.boxes.get_mut(&current).unwrap().mail;
                    if mail[&uid].flags.contains("\\Deleted") {
                        let gone = mail.remove(&uid).unwrap();
                        self.gmail_left(&current, &gone.raw, false);
                        say("* 1 EXPUNGE".into());
                    }
                }
                say(ok);
            }
            ["NOOP"] | ["LOGOUT"] | ["ID", ..] => say(ok),
            _ => say(format!("{tag} BAD unknown command")),
        }
        out
    }
}

/// Collects what is sent; `replies` replaces the answer to DATA, one per message.
pub struct FakeSmtp {
    pub port: u16,
    pub mail: Arc<Mutex<Vec<Vec<u8>>>>,
    /// "slow" stands for a late yes.
    pub replies: Arc<Mutex<Vec<&'static str>>>,
    task: JoinHandle<()>,
}

impl Drop for FakeSmtp {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeSmtp {
    pub async fn start() -> FakeSmtp {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let mail: Arc<Mutex<Vec<Vec<u8>>>> = Arc::default();
        let replies: Arc<Mutex<Vec<&'static str>>> = Arc::default();
        let (m, r) = (mail.clone(), replies.clone());
        let task = tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                tokio::spawn(smtp(stream, m.clone(), r.clone()));
            }
        });
        FakeSmtp {
            port,
            mail,
            replies,
            task,
        }
    }
}

async fn smtp(
    stream: TcpStream,
    mail: Arc<Mutex<Vec<Vec<u8>>>>,
    replies: Arc<Mutex<Vec<&'static str>>>,
) -> Option<()> {
    let (read, mut write) = stream.into_split();
    let mut read = BufReader::new(read);
    write.write_all(b"220 hello\r\n").await.ok()?;
    loop {
        let mut line = String::new();
        if read.read_line(&mut line).await.ok()? == 0 {
            return None;
        }
        let answer = match line
            .split([' ', '\r'])
            .next()
            .unwrap()
            .to_ascii_uppercase()
            .as_str()
        {
            "EHLO" => "250-fake\r\n250 AUTH PLAIN LOGIN",
            "AUTH" => "235 in",
            "DATA" => {
                write.write_all(b"354 go\r\n").await.ok()?;
                let mut data = Vec::new();
                while !data.ends_with(b"\r\n.\r\n") {
                    if read.read_until(b'\n', &mut data).await.ok()? == 0 {
                        return None;
                    }
                }
                let mut answer = replies.lock().unwrap().pop();
                if answer == Some("slow") {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    answer = None;
                }
                if answer.is_none() {
                    mail.lock().unwrap().push(data);
                }
                answer.unwrap_or("250 taken")
            }
            "QUIT" => "221 bye",
            _ => "250 fine",
        };
        write
            .write_all(format!("{answer}\r\n").as_bytes())
            .await
            .ok()?;
    }
}
