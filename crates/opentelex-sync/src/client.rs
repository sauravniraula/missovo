//! A small IMAP client: one command at a time over one connection, with a
//! timeout on every read and write.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use opentelex_core::models::{FolderRole, Security, ServerSettings};
use opentelex_core::{Credential, Error};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::{Instant, timeout_at};
use tokio_util::sync::CancellationToken;

use crate::conn::{self, Io};
use crate::folders;
use crate::wire::{self, Decoder, Fetch, Response, Status, StatusLine};

/// Everything one command may return, literals included.
const MAX_REPLY: usize = 128 * 1024 * 1024;
/// Messages above this are downloaded in pieces of this size.
const PIECE: u64 = 8 * 1024 * 1024;
/// Commands longer than this are refused by some servers.
const MAX_SET: usize = 3000;

#[derive(Debug)]
pub enum Fail {
    /// The account is being removed or the engine is stopping.
    Cancelled,
    /// The connection is of no more use.
    Lost(Error),
    /// The server said NO or BAD; the connection is fine.
    Refused(Refusal),
    /// Neither the network nor the server: credentials, storage, settings.
    Fatal(Error),
}

#[derive(Debug, Clone)]
pub struct Refusal {
    pub bad: bool,
    pub code: Option<String>,
    pub text: String,
}

impl Refusal {
    fn code_is(&self, names: &[&str]) -> bool {
        let code = self.code.as_deref().unwrap_or_default();
        let word = code.split(' ').next().unwrap_or_default();
        names.iter().any(|n| word.eq_ignore_ascii_case(n))
    }
    /// Worth trying again later, going by the RFC 5530 codes.
    pub fn temporary(&self) -> bool {
        self.code_is(&[
            "UNAVAILABLE",
            "INUSE",
            "LIMIT",
            "SERVERBUG",
            "THROTTLED",
            "OVERLOADED",
        ])
    }
}

impl From<Error> for Fail {
    fn from(e: Error) -> Self {
        match e {
            Error::Network(_) | Error::Server(_) => Fail::Lost(e),
            _ => Fail::Fatal(e),
        }
    }
}

impl From<Fail> for Error {
    fn from(f: Fail) -> Self {
        match f {
            Fail::Cancelled => Error::Network("stopped".into()),
            Fail::Lost(e) | Fail::Fatal(e) => e,
            Fail::Refused(r) if r.text.is_empty() => {
                Error::Server("the server refused a command".into())
            }
            Fail::Refused(r) => Error::Server(r.text),
        }
    }
}

pub type Res<T> = Result<T, Fail>;

fn lost(message: impl Into<String>) -> Fail {
    Fail::Lost(Error::Network(message.into()))
}

fn broken(e: &std::io::Error) -> Fail {
    use std::io::ErrorKind::*;
    match e.kind() {
        UnexpectedEof | ConnectionReset | ConnectionAborted | BrokenPipe => {
            lost("the server closed the connection")
        }
        _ => lost(format!("the connection broke: {e}")),
    }
}

#[derive(Debug, Clone)]
pub struct Selected {
    pub path: String,
    pub uid_validity: Option<u32>,
    pub uid_next: Option<u32>,
    pub exists: u32,
    /// 0 when the mailbox does not keep mod-sequences.
    pub modseq: u64,
}

pub struct Client<S = Io> {
    io: S,
    decoder: Decoder,
    tag: u32,
    idle_tag: Option<String>,
    caps: HashSet<String>,
    /// What must never show up in an error, in every form it was sent in.
    secrets: Vec<String>,
    cancel: CancellationToken,
    /// Longest silence while an answer is due.
    silence: Duration,
    pub selected: Option<Selected>,
    /// The selected mailbox changed since it was selected.
    pub changed: bool,
}

struct Reply {
    untagged: Vec<Response>,
    /// The tagged line that ended the command, whatever it says.
    line: StatusLine,
}

enum Piece<'a> {
    Text(String),
    Literal(&'a [u8]),
}

impl Client {
    /// Connected and encrypted as configured, but not signed in.
    pub async fn connect(
        server: &ServerSettings,
        cancel: &CancellationToken,
        silence: Duration,
    ) -> Res<Client> {
        let tcp = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(Fail::Cancelled),
            r = conn::tcp(server) => r?,
        };
        let secure = |tcp| async move {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => Err(Fail::Cancelled),
                r = conn::tls(tcp, server) => Ok(r?),
            }
        };
        match server.imap.security {
            Security::Tls => {
                let mut client = Client::new(secure(tcp).await?, cancel, silence);
                client.greeting().await?;
                Ok(client)
            }
            Security::None => {
                let mut client: Client = Client::new(Box::new(tcp), cancel, silence);
                client.greeting().await?;
                Ok(client)
            }
            Security::StartTls => {
                let mut plain = Client::new(tcp, cancel, silence);
                if plain.greeting().await? == Status::Preauth {
                    // STARTTLS is impossible in this state, which is just what
                    // someone in the middle would want.
                    return Err(Fail::Lost(Error::Server(
                        "the server does not offer an encrypted connection".into(),
                    )));
                }
                if plain.caps.is_empty() {
                    plain.capability().await?;
                }
                if !plain.has("STARTTLS") {
                    return Err(Fail::Lost(Error::Server(
                        "the server does not offer an encrypted connection".into(),
                    )));
                }
                plain.simple("STARTTLS").await.map_err(|f| match f {
                    Fail::Refused(r) => Fail::Lost(Error::Server(format!(
                        "no encrypted connection: {}",
                        r.text
                    ))),
                    other => other,
                })?;
                // Dropping the old client drops whatever arrived early in
                // plain text, along with the capabilities learnt from it.
                let mut client = Client::new(secure(plain.io).await?, cancel, silence);
                client.capability().await?;
                Ok(client)
            }
        }
    }
}

impl<S: conn::Stream> Client<S> {
    fn new(io: S, cancel: &CancellationToken, silence: Duration) -> Self {
        Client {
            io,
            decoder: Decoder::default(),
            tag: 0,
            idle_tag: None,
            caps: HashSet::new(),
            secrets: Vec::new(),
            cancel: cancel.clone(),
            silence,
            selected: None,
            changed: false,
        }
    }

    pub fn has(&self, cap: &str) -> bool {
        self.caps.contains(cap)
    }

    // Reading and writing

    /// Safe to cancel: partial data stays in the decoder.
    async fn next(&mut self, until: Option<Instant>) -> Res<Response> {
        loop {
            let parts = self
                .decoder
                .next()
                .map_err(|e| Fail::Lost(Error::Server(e.into())))?;
            if let Some(mut parts) = parts {
                wire::redact(&mut parts, &self.secrets);
                let response = wire::parse(parts);
                self.note(&response)?;
                return Ok(response);
            }
            self.decoder.buf.reserve(64 * 1024);
            let read = async {
                let read = self.io.read_buf(&mut self.decoder.buf);
                match until {
                    None => Ok(read.await),
                    Some(until) => timeout_at(until.min(Instant::now() + self.silence), read).await,
                }
            };
            let read = tokio::select! {
                biased;
                _ = self.cancel.cancelled() => return Err(Fail::Cancelled),
                r = read => r,
            };
            match read {
                Ok(Ok(0)) => return Err(lost("the server closed the connection")),
                Ok(Ok(_)) => {}
                Ok(Err(e)) => return Err(broken(&e)),
                Err(_) => return Err(lost("the server stopped answering")),
            }
        }
    }

    fn note(&mut self, response: &Response) -> Res<()> {
        match response {
            Response::Capability(caps) => self.caps = caps.iter().cloned().collect(),
            Response::Status(line) | Response::Tagged { line, .. } => {
                if let Some(caps) = line
                    .code
                    .as_deref()
                    .and_then(|c| c.strip_prefix("CAPABILITY "))
                {
                    self.caps = wire::words(caps).into_iter().collect();
                }
                if line.status == Status::Bye {
                    let why = if line.text.is_empty() {
                        "the server closed the connection"
                    } else {
                        &line.text
                    };
                    return Err(lost(why));
                }
            }
            Response::Exists(n) => {
                if let Some(selected) = &mut self.selected
                    && selected.exists != *n
                {
                    selected.exists = *n;
                    self.changed = true;
                }
            }
            Response::Gone => {
                if let Some(selected) = &mut self.selected {
                    selected.exists = selected.exists.saturating_sub(1);
                }
                self.changed = true;
            }
            _ => {}
        }
        Ok(())
    }

    async fn write(&mut self, bytes: &[u8]) -> Res<()> {
        // In pieces, so a slow uplink is not mistaken for a dead one.
        for chunk in bytes.chunks(32 * 1024) {
            let until = Instant::now() + self.silence;
            let io = &mut self.io;
            let write = async {
                io.write_all(chunk).await?;
                io.flush().await
            };
            let done = tokio::select! {
                biased;
                _ = self.cancel.cancelled() => return Err(Fail::Cancelled),
                r = timeout_at(until, write) => r,
            };
            match done {
                Ok(Ok(())) => {}
                Ok(Err(e)) => return Err(broken(&e)),
                Err(_) => return Err(lost("the server stopped reading")),
            }
        }
        Ok(())
    }

    fn next_tag(&mut self) -> String {
        self.tag += 1;
        format!("P{}", self.tag)
    }

    fn deadline(&self) -> Instant {
        // Even a server that trickles bytes has to finish some time.
        Instant::now() + self.silence * 15
    }

    /// Waits for `+` or the end of the command.
    async fn proceed(&mut self, tag: &str, until: Instant) -> Res<Result<Vec<u8>, StatusLine>> {
        loop {
            match self.next(Some(until)).await? {
                Response::Continue(text) => return Ok(Ok(text)),
                Response::Tagged { tag: t, line } if t == tag => return Ok(Err(line)),
                _ => {}
            }
        }
    }

    async fn run(&mut self, pieces: Vec<Piece<'_>>) -> Res<Reply> {
        let tag = self.next_tag();
        let until = self.deadline();
        let mut line = tag.clone().into_bytes();
        line.push(b' ');
        for piece in pieces {
            match piece {
                Piece::Text(text) => line.extend_from_slice(text.as_bytes()),
                Piece::Literal(data) => {
                    line.extend_from_slice(format!("{{{}}}\r\n", data.len()).as_bytes());
                    self.write(&line).await?;
                    line.clear();
                    if let Err(line) = self.proceed(&tag, until).await? {
                        return Ok(Reply {
                            untagged: Vec::new(),
                            line,
                        });
                    }
                    self.write(data).await?;
                }
            }
        }
        line.extend_from_slice(b"\r\n");
        self.write(&line).await?;
        // Sending a large message may have used up most of the time.
        self.collect(&tag, self.deadline()).await
    }

    async fn collect(&mut self, tag: &str, until: Instant) -> Res<Reply> {
        let mut untagged = Vec::new();
        let mut size = 0;
        loop {
            let response = self.next(Some(until)).await?;
            size += match &response {
                Response::Fetch(f) => {
                    let body = |b: &wire::Body| {
                        if let wire::Body::Data(d) = b {
                            d.len()
                        } else {
                            0
                        }
                    };
                    200 + f.bodies.iter().map(|(_, b)| body(b)).sum::<usize>()
                }
                Response::Search(v) => v.len() * 4,
                Response::List { name, .. } => 200 + name.len(),
                _ => 100,
            };
            if size > MAX_REPLY {
                return Err(Fail::Lost(Error::Server(
                    "the server sent too much data at once".into(),
                )));
            }
            match response {
                Response::Tagged { tag: t, line } if t == tag => {
                    return Ok(Reply { untagged, line });
                }
                Response::Other | Response::Tagged { .. } | Response::Continue(_) => {}
                other => untagged.push(other),
            }
        }
    }

    async fn checked(&mut self, pieces: Vec<Piece<'_>>) -> Res<Reply> {
        let reply = self.run(pieces).await?;
        refuse(reply.line.clone())?;
        Ok(reply)
    }

    async fn simple(&mut self, command: &str) -> Res<Reply> {
        self.checked(vec![Piece::Text(command.into())]).await
    }

    // Before signing in

    async fn greeting(&mut self) -> Res<Status> {
        match self.next(Some(Instant::now() + self.silence)).await? {
            Response::Status(line) if matches!(line.status, Status::Ok | Status::Preauth) => {
                Ok(line.status)
            }
            Response::Status(line) => Err(lost(line.text)),
            _ => Err(Fail::Lost(Error::Server(
                "this does not look like an IMAP server".into(),
            ))),
        }
    }

    pub async fn capability(&mut self) -> Res<()> {
        self.simple("CAPABILITY").await.map(drop)
    }

    pub async fn login(&mut self, user: &str, credential: &Credential) -> Res<()> {
        if self.caps.is_empty() {
            self.capability().await?;
        }
        let control = |s: &str| s.chars().any(char::is_control);
        let secret = match credential {
            Credential::Password(p) | Credential::Bearer(p) => p,
        };
        if control(user) || control(secret) {
            return Err(Fail::Fatal(Error::Auth(
                "the user name or password contains invalid characters".into(),
            )));
        }
        self.secrets = vec![
            secret.clone(),
            secret.replace('\\', "\\\\").replace('"', "\\\""),
        ];
        let before = std::mem::take(&mut self.caps);
        let had = |cap: &str| before.contains(cap);
        let ir = had("SASL-IR");
        let line = match credential {
            Credential::Bearer(token) => {
                let blob = format!("user={user}\x01auth=Bearer {token}\x01\x01");
                self.authenticate("XOAUTH2", &blob, ir).await?
            }
            Credential::Password(password) if had("AUTH=PLAIN") => {
                let line = self
                    .authenticate("PLAIN", &format!("\0{user}\0{password}"), ir)
                    .await?;
                // Advertised but not understood: LOGIN may still work.
                if line.status == Status::Bad && !had("LOGINDISABLED") {
                    self.login_command(user, password).await?
                } else {
                    line
                }
            }
            Credential::Password(password) => {
                if had("LOGINDISABLED") {
                    let text = "this server does not accept passwords, or not over this connection";
                    return Err(Fail::Fatal(Error::Auth(text.into())));
                }
                self.login_command(user, password).await?
            }
        };
        if let Err(Fail::Refused(refusal)) = refuse(line) {
            let text = if refusal.text.is_empty() {
                "the server refused the sign-in".into()
            } else {
                refusal.text.clone()
            };
            return Err(if refusal.temporary() {
                Fail::Lost(Error::Server(text))
            } else {
                Fail::Fatal(Error::Auth(text))
            });
        }
        if self.caps.is_empty() {
            self.capability().await?;
        }
        if self.has("ID") {
            // Some providers refuse to open mailboxes for clients that do not say who they are.
            let _ = self
                .run(vec![Piece::Text("ID (\"name\" \"Opentelex\")".into())])
                .await?;
        }
        Ok(())
    }

    async fn login_command(&mut self, user: &str, password: &str) -> Res<StatusLine> {
        let pieces = vec![
            Piece::Text("LOGIN ".into()),
            astring(user),
            Piece::Text(" ".into()),
            astring(password),
        ];
        Ok(self.run(pieces).await?.line)
    }

    async fn authenticate(
        &mut self,
        mechanism: &str,
        blob: &str,
        initial: bool,
    ) -> Res<StatusLine> {
        let tag = self.next_tag();
        let until = self.deadline();
        let blob = BASE64_STANDARD.encode(blob);
        self.secrets.push(blob.clone());
        if initial {
            self.write(format!("{tag} AUTHENTICATE {mechanism} {blob}\r\n").as_bytes())
                .await?;
        } else {
            self.write(format!("{tag} AUTHENTICATE {mechanism}\r\n").as_bytes())
                .await?;
            if let Err(line) = self.proceed(&tag, until).await? {
                return Ok(line);
            }
            self.write(format!("{blob}\r\n").as_bytes()).await?;
        }
        for _ in 0..3 {
            match self.proceed(&tag, until).await? {
                Err(line) => return Ok(line),
                // XOAUTH2 explains a failure here and wants an empty answer.
                Ok(_) => self.write(b"\r\n").await?,
            }
        }
        Err(Fail::Lost(Error::Server(
            "the sign-in did not finish".into(),
        )))
    }

    /// Whether the connection is still alive, within `patience`.
    pub async fn noop(&mut self, patience: Duration) -> Res<()> {
        let usual = self.silence;
        self.silence = patience.min(usual);
        let done = self.simple("NOOP").await.map(drop);
        self.silence = usual;
        done
    }

    /// Best effort.
    pub async fn logout(mut self) {
        self.silence = self.silence.min(Duration::from_secs(3));
        let _ = self.run(vec![Piece::Text("LOGOUT".into())]).await;
        let _ = tokio::time::timeout(self.silence, self.io.shutdown()).await;
    }

    // Mailboxes

    /// (attributes, delimiter, raw name) of every mailbox.
    pub async fn list(&mut self) -> Res<Vec<(Vec<String>, Option<char>, Vec<u8>)>> {
        let extended = self.has("SPECIAL-USE") && self.has("LIST-EXTENDED");
        let reply = if extended {
            match self.simple("LIST \"\" \"*\" RETURN (SPECIAL-USE)").await {
                Err(Fail::Refused(_)) => self.simple("LIST \"\" \"*\"").await?,
                other => other?,
            }
        } else {
            self.simple("LIST \"\" \"*\"").await?
        };
        let lists = reply.untagged.into_iter().filter_map(|r| match r {
            Response::List {
                attrs,
                delimiter,
                name,
            } => Some((attrs, delimiter, name)),
            _ => None,
        });
        Ok(lists.collect())
    }

    pub async fn select(&mut self, path: &str) -> Res<Selected> {
        self.selected = None;
        let mut reply = Err(Fail::Refused(Refusal {
            bad: true,
            code: None,
            text: String::new(),
        }));
        if self.has("CONDSTORE") {
            let pieces = vec![
                Piece::Text("SELECT ".into()),
                astring(path),
                Piece::Text(" (CONDSTORE)".into()),
            ];
            reply = self.checked(pieces).await;
        }
        if matches!(&reply, Err(Fail::Refused(r)) if r.bad) {
            reply = self
                .checked(vec![Piece::Text("SELECT ".into()), astring(path)])
                .await;
        }
        let mut out = Selected {
            path: path.into(),
            uid_validity: None,
            uid_next: None,
            exists: 0,
            modseq: 0,
        };
        for response in reply?.untagged {
            match response {
                Response::Exists(n) => out.exists = n,
                Response::Status(line) => {
                    let code = line.code.unwrap_or_default();
                    let (name, value) = code.split_once(' ').unwrap_or((&code, ""));
                    let value = value.trim();
                    match name.to_ascii_uppercase().as_str() {
                        "UIDVALIDITY" => out.uid_validity = value.parse().ok().filter(|n| *n > 0),
                        "UIDNEXT" => out.uid_next = value.parse().ok().filter(|n| *n > 0),
                        "HIGHESTMODSEQ" => out.modseq = value.parse().unwrap_or(0),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        // Stored as a signed 64-bit integer, which is also the protocol's limit.
        out.modseq = out.modseq.min(i64::MAX as u64);
        self.changed = false;
        self.selected = Some(out.clone());
        Ok(out)
    }

    pub async fn create(&mut self, path: &str) -> Res<()> {
        self.checked(vec![Piece::Text("CREATE ".into()), astring(path)])
            .await
            .map(drop)
    }

    /// Returns UIDVALIDITY and UID of the new message if the server tells.
    pub async fn append(
        &mut self,
        path: &str,
        flags: &str,
        message: &[u8],
    ) -> Res<Option<(u32, u32)>> {
        let pieces = vec![
            Piece::Text("APPEND ".into()),
            astring(path),
            Piece::Text(format!(" ({flags}) ")),
            Piece::Literal(message),
        ];
        let reply = self.checked(pieces).await?;
        Ok(reply.line.code.as_deref().and_then(append_uid))
    }

    /// Finds the folder for this role, or creates it where this server keeps
    /// its folders. Returns its path.
    pub async fn role_folder(&mut self, role: FolderRole) -> Res<String> {
        let list = self.list().await?;
        let delimiter = list.iter().find_map(|(_, delimiter, _)| *delimiter);
        let listed = folders::sort_out(list, self.has("X-GM-EXT-1"));
        if let Some(found) = listed.iter().find(|f| f.role == role) {
            return Ok(found.path.clone());
        }
        let mut refused = None;
        for path in folders::new_paths(&listed, delimiter, role) {
            match self.create(&path).await {
                Ok(()) => return Ok(path),
                Err(Fail::Refused(refusal)) => refused = refused.or(Some(refusal)),
                Err(e) => return Err(e),
            }
        }
        Err(refused.map_or_else(|| lost("the server lists no folders"), Fail::Refused))
    }

    // Messages in the selected mailbox

    /// Ascending, without duplicates.
    pub async fn search(&mut self, criteria: &str) -> Res<Vec<u32>> {
        self.search_pieces(vec![Piece::Text(format!("UID SEARCH {criteria}"))])
            .await
    }

    /// Messages with exactly this Message-ID. The server only looks for
    /// substrings, and the sender chooses the id.
    pub async fn find_message_id(&mut self, id: &str) -> Res<Vec<u32>> {
        if id.is_empty() {
            return Ok(Vec::new());
        }
        let hits = self
            .search_pieces(vec![
                Piece::Text("UID SEARCH HEADER Message-ID ".into()),
                astring(id),
            ])
            .await?;
        let mut found = Vec::new();
        for set in sets(&hits[hits.len().saturating_sub(200)..]) {
            let what = "(UID BODY.PEEK[HEADER.FIELDS (MESSAGE-ID)])";
            for (uid, mut fetched) in self.fetch(&set, what).await?.0 {
                let Some((_, wire::Body::Data(header))) = fetched.bodies.pop() else {
                    continue;
                };
                if hits.binary_search(&uid).is_ok()
                    && opentelex_mime::parse(&header).message_id == id
                {
                    found.push(uid);
                }
            }
        }
        Ok(found)
    }

    /// A message as it is, unless it is gone or too large.
    pub async fn whole(&mut self, uid: u32) -> Res<Option<Vec<u8>>> {
        let (mut found, _) = self.fetch(&uid.to_string(), "(UID BODY.PEEK[])").await?;
        match found.remove(&uid).and_then(|mut f| f.take_body("")) {
            Some(wire::Body::Data(data)) => Ok(Some(data)),
            _ => Ok(None),
        }
    }

    /// The same for a message of known size, in pieces that are never too large.
    pub async fn whole_in_pieces(&mut self, uid: u32, size: u64) -> Res<Option<Vec<u8>>> {
        if size <= PIECE {
            return self.whole(uid).await;
        }
        let mut data: Vec<u8> = Vec::new();
        // The size may be a lie, so go on until there is nothing left.
        while data.len() as u64 <= size {
            let what = format!("(UID BODY.PEEK[]<{}.{PIECE}>)", data.len());
            let (mut found, _) = self.fetch(&uid.to_string(), &what).await?;
            match found.remove(&uid).and_then(|mut f| f.take_body("")) {
                Some(wire::Body::Data(piece)) => {
                    let last = (piece.len() as u64) < PIECE;
                    data.extend(piece);
                    if last {
                        return Ok(Some(data));
                    }
                }
                _ => return Ok(None),
            }
        }
        Ok(None)
    }

    async fn search_pieces(&mut self, pieces: Vec<Piece<'_>>) -> Res<Vec<u32>> {
        let reply = self.checked(pieces).await?;
        let mut uids = Vec::new();
        for response in reply.untagged {
            if let Response::Search(found) = response {
                uids.extend(found);
            }
        }
        uids.sort_unstable();
        uids.dedup();
        Ok(uids)
    }

    /// By UID. Servers may refuse part of a request, so this also returns the
    /// refusal, if any: then a missing message says nothing about the message.
    pub async fn fetch(
        &mut self,
        set: &str,
        what: &str,
    ) -> Res<(BTreeMap<u32, Fetch>, Option<Refusal>)> {
        let reply = self
            .run(vec![Piece::Text(format!("UID FETCH {set} {what}"))])
            .await?;
        let mut out: BTreeMap<u32, Fetch> = BTreeMap::new();
        for response in reply.untagged {
            let Response::Fetch(f) = response else {
                continue;
            };
            let Some(uid) = f.uid else { continue };
            // One message may come in several pieces.
            let entry = out.entry(uid).or_default();
            entry.uid = Some(uid);
            entry.flags = f.flags.or(entry.flags.take());
            entry.size = f.size.or(entry.size);
            entry.structure = f.structure.or(entry.structure.take());
            entry.bodies.extend(f.bodies);
        }
        match refuse(reply.line) {
            Ok(()) => Ok((out, None)),
            Err(Fail::Refused(refusal)) => Ok((out, Some(refusal))),
            Err(e) => Err(e),
        }
    }

    pub async fn store_flags(&mut self, uids: &[u32], add: bool, flag: &str) -> Res<()> {
        let sign = if add { '+' } else { '-' };
        for set in sets(uids) {
            self.simple(&format!("UID STORE {set} {sign}FLAGS.SILENT ({flag})"))
                .await?;
        }
        Ok(())
    }

    /// UID MOVE or UID COPY. Returns the new UIDs by old UID, as far as the server tells.
    pub async fn transfer(&mut self, verb: &str, uids: &[u32], to: &str) -> Res<HashMap<u32, u32>> {
        let mut map = HashMap::new();
        for set in sets(uids) {
            let pieces = vec![Piece::Text(format!("UID {verb} {set} ")), astring(to)];
            let reply = self.checked(pieces).await?;
            let untagged = reply.untagged.into_iter().filter_map(|r| match r {
                Response::Status(line) => Some(line),
                _ => None,
            });
            for line in untagged.chain([reply.line]) {
                map.extend(
                    line.code
                        .as_deref()
                        .and_then(|c| copy_uid(c, uids.len()))
                        .unwrap_or_default(),
                );
            }
        }
        Ok(map)
    }

    /// Only for servers with UIDPLUS. A bare EXPUNGE would also remove
    /// messages that other clients marked as deleted.
    pub async fn expunge(&mut self, uids: &[u32]) -> Res<()> {
        for set in sets(uids) {
            self.simple(&format!("UID EXPUNGE {set}")).await?;
        }
        Ok(())
    }

    // IDLE

    /// False when the server does not want to after all.
    pub async fn idle(&mut self) -> Res<bool> {
        let tag = self.next_tag();
        self.write(format!("{tag} IDLE\r\n").as_bytes()).await?;
        match self.proceed(&tag, Instant::now() + self.silence).await? {
            Ok(_) => {
                self.idle_tag = Some(tag);
                Ok(true)
            }
            Err(_) => Ok(false),
        }
    }

    /// Returns when the mailbox changed or the server ended IDLE. Safe to cancel.
    pub async fn idle_event(&mut self) -> Res<()> {
        while !self.changed {
            match self.next(None).await? {
                Response::Fetch(_) => self.changed = true,
                Response::Tagged { tag, .. } if Some(&tag) == self.idle_tag.as_ref() => {
                    self.idle_tag = None;
                    return Ok(());
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub async fn idle_done(&mut self, patience: Duration) -> Res<()> {
        let Some(tag) = self.idle_tag.take() else {
            return Ok(());
        };
        let usual = self.silence;
        self.silence = patience.min(usual);
        let done = async {
            self.write(b"DONE\r\n").await?;
            let until = Instant::now() + self.silence;
            loop {
                match self.next(Some(until)).await? {
                    Response::Tagged { tag: t, .. } if t == tag => return Ok(()),
                    Response::Fetch(_) => self.changed = true,
                    _ => {}
                }
            }
        }
        .await;
        self.silence = usual;
        done
    }
}

fn refuse(line: StatusLine) -> Res<()> {
    match line.status {
        Status::Ok | Status::Preauth => Ok(()),
        status => Err(Fail::Refused(Refusal {
            bad: status == Status::Bad,
            code: line.code,
            text: line.text,
        })),
    }
}

/// A quoted string where that is allowed, a literal otherwise.
fn astring(text: &str) -> Piece<'_> {
    if text.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        Piece::Text(format!(
            "\"{}\"",
            text.replace('\\', "\\\\").replace('"', "\\\"")
        ))
    } else {
        Piece::Literal(text.as_bytes())
    }
}

/// UID sets such as "1:5,9", none of them too long for a command line.
pub fn sets(uids: &[u32]) -> Vec<String> {
    let mut uids: Vec<u32> = uids.iter().copied().filter(|u| *u > 0).collect();
    uids.sort_unstable();
    uids.dedup();
    let mut out = Vec::new();
    let mut set = String::new();
    let mut i = 0;
    while i < uids.len() {
        let start = uids[i];
        while i + 1 < uids.len() && uids[i + 1] == uids[i] + 1 {
            i += 1;
        }
        if set.len() > MAX_SET {
            out.push(std::mem::take(&mut set));
        }
        if !set.is_empty() {
            set.push(',');
        }
        set.push_str(&if start == uids[i] {
            start.to_string()
        } else {
            format!("{start}:{}", uids[i])
        });
        i += 1;
    }
    if !set.is_empty() {
        out.push(set);
    }
    out
}

fn append_uid(code: &str) -> Option<(u32, u32)> {
    let mut words = code.split_ascii_whitespace();
    if !words.next()?.eq_ignore_ascii_case("APPENDUID") {
        return None;
    }
    let (validity, uid) = (words.next()?.parse().ok()?, words.next()?.parse().ok()?);
    (validity > 0 && uid > 0).then_some((validity, uid))
}

fn copy_uid(code: &str, limit: usize) -> Option<HashMap<u32, u32>> {
    let mut words = code.split_ascii_whitespace();
    if !words.next()?.eq_ignore_ascii_case("COPYUID") {
        return None;
    }
    let _validity = words.next()?;
    let from = expand(words.next()?, limit)?;
    let to = expand(words.next()?, limit)?;
    (from.len() == to.len()).then(|| from.into_iter().zip(to).collect())
}

/// None when the set is malformed or names more than `limit` messages.
fn expand(set: &str, limit: usize) -> Option<Vec<u32>> {
    let mut out = Vec::new();
    for range in set.split(',') {
        let (a, b) = range.split_once(':').unwrap_or((range, range));
        let (a, b): (u32, u32) = (a.parse().ok()?, b.parse().ok()?);
        let (a, b) = (a.min(b), a.max(b));
        if a == 0 || (b - a) as usize >= limit.saturating_sub(out.len()) {
            return None;
        }
        out.extend(a..=b);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uid_sets() {
        assert_eq!(sets(&[3, 1, 2, 9, 0, 9]), ["1:3,9"]);
        assert_eq!(sets(&[u32::MAX - 1, u32::MAX]), ["4294967294:4294967295"]);
        assert!(sets(&[]).is_empty());
        let sparse: Vec<u32> = (0..5000).map(|n| n * 2 + 1_000_000).collect();
        let many = sets(&sparse);
        assert!(many.len() > 1 && many.iter().all(|s| s.len() < MAX_SET + 30));
        let total: usize = many.iter().map(|s| s.split(',').count()).sum();
        assert_eq!(total, 5000);
    }

    #[test]
    fn copyuid_is_bounded() {
        let map = copy_uid("COPYUID 38505 304,319:320 3956:3958", 3).unwrap();
        assert_eq!((map[&304], map[&319], map[&320]), (3956, 3957, 3958));
        for bad in [
            "COPYUID 1 1:4294967295 1:4294967295",
            "COPYUID 1 1:2 5",
            "COPYUID 1",
            "COPYUID 1 0 0",
            "COPYUID 1 * *",
        ] {
            assert!(copy_uid(bad, 3).is_none(), "{bad}");
        }
    }

    #[test]
    fn appenduid() {
        assert_eq!(append_uid("APPENDUID 38505 3955"), Some((38505, 3955)));
        for bad in [
            "APPENDUID 1",
            "APPENDUID 1 0",
            "APPENDUID 1 5:9",
            "COPYUID 1 2 3",
            "",
        ] {
            assert_eq!(append_uid(bad), None, "{bad}");
        }
    }

    #[test]
    fn quoting() {
        let quoted = |s| match astring(s) {
            Piece::Text(t) => t,
            Piece::Literal(_) => "literal".into(),
        };
        assert_eq!(quoted(r#"a "b\ c"#), r#""a \"b\\ c""#);
        assert_eq!(quoted("a\r\nX LOGOUT"), "literal");
        assert_eq!(quoted("pä"), "literal");
    }
}
