//! A deliberately small IMAP client. It shares no code with opentelex-sync, so it
//! can check what really happened on the server.

use std::io::{BufRead, BufReader, Error, Read, Result, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

pub struct Mailbox {
    io: BufReader<TcpStream>,
}

/// One untagged response: its text, and the literals it carried.
struct Response {
    text: String,
    literals: Vec<Vec<u8>>,
}

impl Mailbox {
    pub fn open(address: impl ToSocketAddrs, user: &str, password: &str) -> Result<Mailbox> {
        let tcp = TcpStream::connect(address)?;
        tcp.set_read_timeout(Some(Duration::from_secs(20)))?;
        let mut mailbox = Mailbox {
            io: BufReader::new(tcp),
        };
        mailbox.response()?;
        mailbox.run(&format!("LOGIN {} {}", quote(user), quote(password)))?;
        Ok(mailbox)
    }

    /// `date` is Unix seconds; `flags` as in `\\Seen \\Flagged`.
    pub fn append(&mut self, folder: &str, flags: &str, date: i64, raw: &[u8]) -> Result<()> {
        // "Thu, 24 Dec 2026 10:00:00 +0000" becomes "24-Dec-2026 10:00:00 +0000".
        let date = mail_builder::headers::date::Date::new(date).to_rfc822();
        let date: Vec<&str> = date.split_whitespace().collect();
        let [_, day, month, year, time, zone] = date[..] else {
            return Err(Error::other("unexpected date format"));
        };
        // LITERAL+, so there is no need to wait for a continuation.
        write!(
            self.io.get_mut(),
            "x APPEND {} ({flags}) \"{day:0>2}-{month}-{year} {time} {zone}\" {{{}+}}\r\n",
            quote(folder),
            raw.len()
        )?;
        self.io.get_mut().write_all(raw)?;
        self.io.get_mut().write_all(b"\r\n")?;
        self.finish("APPEND").map(drop)
    }

    /// UIDs of the messages with this Message-ID (without angle brackets).
    pub fn find(&mut self, folder: &str, message_id: &str) -> Result<Vec<u32>> {
        self.search(folder, &format!("HEADER Message-ID {}", quote(message_id)))
    }

    pub fn uids(&mut self, folder: &str) -> Result<Vec<u32>> {
        self.search(folder, "ALL")
    }

    /// Any IMAP search expression.
    pub fn search(&mut self, folder: &str, query: &str) -> Result<Vec<u32>> {
        self.select(folder)?;
        let responses = self.run(&format!("UID SEARCH {query}"))?;
        Ok(responses
            .iter()
            .filter_map(|r| r.text.strip_prefix("* SEARCH"))
            .flat_map(str::split_whitespace)
            .filter_map(|uid| uid.parse().ok())
            .collect())
    }

    /// System flags such as `\\Seen`, leaving out `\\Recent`.
    pub fn flags(&mut self, folder: &str, uid: u32) -> Result<Vec<String>> {
        self.select(folder)?;
        let responses = self.run(&format!("UID FETCH {uid} (FLAGS)"))?;
        let flags = responses
            .iter()
            .find_map(|r| r.text.split_once("FLAGS (")?.1.split_once(')'))
            .ok_or_else(|| Error::other(format!("no message {uid} in {folder}")))?;
        Ok(flags
            .0
            .split_whitespace()
            .filter(|f| f.starts_with('\\') && *f != "\\Recent")
            .map(str::to_owned)
            .collect())
    }

    pub fn raw(&mut self, folder: &str, uid: u32) -> Result<Vec<u8>> {
        self.select(folder)?;
        self.run(&format!("UID FETCH {uid} (BODY.PEEK[])"))?
            .into_iter()
            .find_map(|r| r.literals.into_iter().next())
            .ok_or_else(|| Error::other(format!("no message {uid} in {folder}")))
    }

    /// `change` as in `+FLAGS (\\Seen)`.
    pub fn store(&mut self, folder: &str, uid: u32, change: &str) -> Result<()> {
        self.select(folder)?;
        self.run(&format!("UID STORE {uid} {change}")).map(drop)
    }

    pub fn move_to(&mut self, from: &str, uid: u32, to: &str) -> Result<()> {
        self.select(from)?;
        self.run(&format!("UID MOVE {uid} {}", quote(to))).map(drop)
    }

    pub fn delete(&mut self, folder: &str, uid: u32) -> Result<()> {
        self.store(folder, uid, "+FLAGS (\\Deleted)")?;
        self.run(&format!("UID EXPUNGE {uid}")).map(drop)
    }

    pub fn create(&mut self, folder: &str) -> Result<()> {
        self.run(&format!("CREATE {}", quote(folder))).map(drop)
    }

    fn select(&mut self, folder: &str) -> Result<()> {
        self.run(&format!("SELECT {}", quote(folder))).map(drop)
    }

    fn run(&mut self, command: &str) -> Result<Vec<Response>> {
        write!(self.io.get_mut(), "x {command}\r\n")?;
        self.finish(command)
    }

    /// Collects untagged responses up to the tagged one, which must be OK.
    fn finish(&mut self, command: &str) -> Result<Vec<Response>> {
        let mut responses = Vec::new();
        loop {
            let response = self.response()?;
            match response.text.strip_prefix("x ") {
                None => responses.push(response),
                Some(status) if status.starts_with("OK") => return Ok(responses),
                Some(status) => return Err(Error::other(format!("{command}: {status}"))),
            }
        }
    }

    fn response(&mut self) -> Result<Response> {
        let mut response = Response {
            text: String::new(),
            literals: Vec::new(),
        };
        loop {
            let mut line = String::new();
            if self.io.read_line(&mut line)? == 0 {
                return Err(Error::other("the IMAP server hung up"));
            }
            let line = line.trim_end();
            response.text += line;
            let size = line
                .strip_suffix('}')
                .and_then(|l| l.rsplit_once('{')?.1.parse().ok());
            let Some(size) = size else {
                return Ok(response);
            };
            let mut literal = vec![0; size];
            self.io.read_exact(&mut literal)?;
            response.literals.push(literal);
        }
    }
}

fn quote(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}
