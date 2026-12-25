//! Random users, connections and second clients against a model of an IMAP
//! server. Whatever happens, the store has to end up equal to the server, and
//! with nobody else interfering, the server equal to what the user did.

use std::collections::{BTreeMap, BTreeSet};

use opentelex_core::MailAccess;
use opentelex_core::models::*;
use opentelex_core::store::*;

use crate::support::*;

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n
    }
    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

#[derive(Default)]
struct Server {
    /// Folder path to UID to (message number, flags).
    folders: BTreeMap<String, BTreeMap<u32, (usize, Flags)>>,
    next_uid: u32,
    messages: Vec<ParsedMessage>,
    /// Archive holds everything outside trash and spam, whatever is moved.
    gmail: bool,
}

impl Server {
    fn add(&mut self, folder: &str, message: usize, flags: Flags) -> u32 {
        self.next_uid += 1;
        self.folders
            .get_mut(folder)
            .unwrap()
            .insert(self.next_uid, (message, flags));
        self.next_uid
    }

    fn uid_of(&self, folder: &str, message: usize) -> Option<u32> {
        self.folders[folder]
            .iter()
            .find(|(_, m)| m.0 == message)
            .map(|(uid, _)| *uid)
    }

    fn move_uid(&mut self, from: &str, to: &str, uid: u32) -> Option<u32> {
        let (message, flags) = *self.folders[from].get(&uid)?;
        if !self.gmail {
            self.folders.get_mut(from).unwrap().remove(&uid);
            return Some(self.add(to, message, flags));
        }
        let away = |folder: &str| matches!(folder, "Trash" | "Spam");
        if away(to) {
            for folder in self.folders.values_mut() {
                folder.retain(|_, m| m.0 != message);
            }
            return Some(self.add(to, message, flags));
        }
        if from != "Archive" {
            self.folders.get_mut(from).unwrap().remove(&uid);
        }
        if away(from) && to != "Archive" {
            self.add("Archive", message, flags);
        }
        Some(
            self.uid_of(to, message)
                .unwrap_or_else(|| self.add(to, message, flags)),
        )
    }

    fn set_flags(&mut self, folder: &str, uid: u32, seen: Option<bool>, flagged: Option<bool>) {
        let Some((message, mut flags)) = self.folders[folder].get(&uid).copied() else {
            return;
        };
        flags.seen = seen.unwrap_or(flags.seen);
        flags.flagged = flagged.unwrap_or(flags.flagged);
        for (path, mails) in &mut self.folders {
            for (id, mail) in mails.iter_mut() {
                if mail.0 == message && (self.gmail || (path == folder && *id == uid)) {
                    mail.1 = flags;
                }
            }
        }
    }
}

struct World {
    store: TestStore,
    account: i64,
    ids: BTreeMap<String, i64>,
    server: Server,
    rng: Rng,
    clock: i64,
    log: Vec<String>,
}

impl World {
    fn new(seed: u64, gmail: bool) -> World {
        let (store, m) = setup();
        let ids: BTreeMap<String, i64> = store
            .folders()
            .unwrap()
            .into_iter()
            .map(|f| (f.path, f.id))
            .collect();
        let folders = ids
            .keys()
            .map(|path| (path.clone(), BTreeMap::new()))
            .collect();
        let server = Server {
            folders,
            gmail,
            ..Default::default()
        };
        let rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        World {
            store,
            account: m.account,
            ids,
            server,
            rng,
            clock: 1000,
            log: Vec::new(),
        }
    }

    fn deliver(&mut self) {
        let number = self.server.messages.len();
        let id = format!("m{number}");
        let parent =
            (number > 0 && self.rng.chance(60)).then(|| format!("m{}", self.rng.below(number)));
        let mut message = match &parent {
            Some(parent) => reply(&id, number as i64, &[parent]),
            None => mail(&id, number as i64),
        };
        let sent = self.rng.chance(20);
        if sent {
            message = own(message);
        }
        self.server.messages.push(message);
        let flags = Flags {
            seen: sent,
            flagged: false,
        };
        self.server
            .add(if sent { "Sent" } else { "INBOX" }, number, flags);
        if self.server.gmail {
            self.server.add("Archive", number, flags);
        }
        self.log
            .push(format!("deliver {id} re {parent:?} sent {sent}"));
    }

    fn act(&mut self) {
        let threads = [View::All, View::Trash, View::Spam]
            .map(|view| self.store.list(view))
            .concat();
        if threads.is_empty() {
            return;
        }
        let picked: Vec<i64> = (0..=self.rng.below(2))
            .map(|_| threads[self.rng.below(threads.len())])
            .collect();
        use ThreadAction::*;
        let action = match self.rng.below(13) {
            0 | 1 => Archive,
            2 => Trash,
            3 => Spam,
            4 | 5 => Inbox,
            6 => Read,
            7 => Unread,
            8 => Star,
            9 => Unstar,
            10 | 11 => Restore,
            _ => Move {
                folder_id: self.ids["Work"],
            },
        };
        self.log.push(format!("act {picked:?} {action:?}"));
        self.store.apply(&picked, &action).unwrap();
    }

    /// One pass over the queue. `trouble` allows errors, `refuse` final ones.
    fn replay(&mut self, trouble: bool, refuse: bool) {
        self.clock += 100;
        for op in self.store.pending_ops(self.account, self.clock).unwrap() {
            let luck = if trouble { self.rng.below(10) } else { 9 };
            self.log.push(format!("op {op:?} luck {luck}"));
            if luck == 0 || (luck == 1 && !refuse) {
                self.store
                    .fail_op(op.id, "offline", Some(self.clock + 50))
                    .unwrap();
                continue;
            }
            if luck == 1 {
                self.store.fail_op(op.id, "refused", None).unwrap();
                continue;
            }
            let mut uids = Vec::new();
            match &op.kind {
                OpKind::SetFlags {
                    folder,
                    uids,
                    seen,
                    flagged,
                } => {
                    uids.iter()
                        .for_each(|uid| self.server.set_flags(folder, *uid, *seen, *flagged));
                }
                OpKind::Move { from, to, messages } => {
                    for (id, uid) in messages {
                        uids.extend(self.server.move_uid(from, to, *uid).map(|new| (*id, new)));
                    }
                }
            }
            match luck {
                // Carried out, but the connection broke before the answer.
                2 | 3 => self
                    .store
                    .fail_op(op.id, "lost", Some(self.clock + 50))
                    .unwrap(),
                // No UIDPLUS.
                4 | 5 => self.store.finish_op(op.id, &[]).unwrap(),
                _ => self.store.finish_op(op.id, &uids).unwrap(),
            }
        }
    }

    fn sync(&mut self, path: &str) {
        self.log.push(format!("sync {path}"));
        let folder = self.ids[path];
        let there = &self.server.folders[path];
        let known: BTreeSet<u32> = self
            .store
            .uids(folder)
            .unwrap()
            .into_iter()
            .map(|(uid, _)| uid)
            .collect();
        let gone: Vec<u32> = known
            .iter()
            .copied()
            .filter(|uid| !there.contains_key(uid))
            .collect();
        self.store.remove_uids(folder, &gone).unwrap();
        let new: Vec<_> = there
            .iter()
            .filter(|(uid, _)| !known.contains(uid))
            .map(|(uid, (message, flags))| (*uid, *flags, self.server.messages[*message].clone()))
            .collect();
        self.store.insert_messages(folder, &new).unwrap();
        let flags: Vec<_> = there
            .iter()
            .map(|(uid, (_, flags))| (*uid, *flags))
            .collect();
        self.store.sync_flags(folder, &flags).unwrap();
        let state = FolderState {
            uid_validity: 1,
            uid_next: self.server.next_uid + 1,
            ..Default::default()
        };
        self.store.set_folder_state(folder, &state).unwrap();
    }

    fn other_client(&mut self) {
        let paths: Vec<String> = self.ids.keys().cloned().collect();
        let path = &paths[self.rng.below(paths.len())];
        let uids: Vec<u32> = self.server.folders[path].keys().copied().collect();
        if uids.is_empty() {
            return;
        }
        let uid = uids[self.rng.below(uids.len())];
        match self.rng.below(3) {
            0 => {
                let (seen, flagged) = (self.rng.chance(50), self.rng.chance(50));
                self.server.set_flags(path, uid, Some(seen), Some(flagged));
            }
            1 => {
                let to = &paths[self.rng.below(paths.len())];
                if to != path {
                    self.server.move_uid(path, to, uid);
                }
            }
            _ => drop(self.server.folders.get_mut(path).unwrap().remove(&uid)),
        }
        self.log.push(format!("other client on {path} {uid}"));
    }

    /// The aggregates have to agree with the messages after every step.
    fn check(&self) {
        let sql = self.store.sql();
        let mut listed = BTreeSet::new();
        for view in [View::All, View::Trash, View::Spam] {
            listed.extend(self.store.list(view));
        }
        for id in &listed {
            let ThreadDetail {
                thread, messages, ..
            } = self.store.thread(*id).unwrap();
            assert_eq!(thread.message_count, messages.len() as i64);
            let ids: BTreeSet<_> = messages.iter().map(|m| &m.message_id).collect();
            assert_eq!(ids.len(), messages.len(), "a message is shown twice");
            let role = |m: &&Message| self.store_role(m.folder_id);
            let live = |m: &&Message| !matches!(role(m), "Trash" | "Spam");
            let any_live = messages.iter().any(|m| live(&m));
            let counted = || messages.iter().filter(|m| live(m) || !any_live);
            assert_eq!(thread.unread, counted().any(|m| m.unread));
            assert_eq!(thread.starred, counted().any(|m| m.starred));
        }
        for (path, id) in &self.ids {
            let query = ThreadQuery {
                folder_id: Some(*id),
                limit: 200,
                ..Default::default()
            };
            let shown: BTreeSet<i64> = ids(&self.store.threads(&query).unwrap())
                .into_iter()
                .collect();
            let actual: BTreeSet<i64> = sql
                .prepare(
                    "SELECT c.thread_id FROM messages m JOIN contents c ON c.id = m.content_id
                     WHERE m.folder_id = ?1 AND m.hidden = 0",
                )
                .unwrap()
                .query_map([id], |r| r.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            assert_eq!(shown, actual, "{path}");
        }
        let empty: i64 = sql
            .query_row(
                "SELECT count(*) FROM ops WHERE id NOT IN (SELECT op_id FROM op_messages)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(empty, 0);
    }

    fn store_role(&self, folder: i64) -> &str {
        self.ids.iter().find(|(_, id)| **id == folder).unwrap().0
    }

    /// What the user sees: message, folder, read, starred.
    fn visible(&self) -> Vec<(String, i64, bool, bool)> {
        self.store
            .sql()
            .prepare(
                "SELECT c.message_id, m.folder_id, m.seen, m.flagged FROM messages m
                 JOIN contents c ON c.id = m.content_id WHERE m.hidden = 0 ORDER BY 1, 2",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    fn sync_all(&mut self) {
        for path in self.ids.keys().cloned().collect::<Vec<_>>() {
            self.sync(&path);
        }
    }

    fn settle(&mut self) {
        for round in 0..8 {
            if round == 4 {
                // A day later, moved mail that another client has deleted
                // before it was seen in its new folder is given up.
                self.store
                    .sql()
                    .execute("UPDATE messages SET moved_at = moved_at - 100000", [])
                    .unwrap();
            }
            self.replay(false, false);
            self.sync_all();
            self.check();
        }
        assert_eq!(self.store.count("ops"), 0, "the queue never empties");
        for (path, id) in &self.ids {
            let there: Vec<(u32, Flags)> = self.server.folders[path]
                .iter()
                .map(|(uid, (_, flags))| (*uid, *flags))
                .collect();
            assert_eq!(self.store.uids(*id).unwrap(), there, "{path}");
            let unread = there.iter().filter(|(_, f)| !f.seen).count() as i64;
            assert_eq!(
                self.store.counts(*id),
                (unread, there.len() as i64),
                "{path}"
            );
        }
    }
}

fn run(seed: u64, gmail: bool, interference: bool) {
    let mut world = World::new(seed, gmail);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        for _ in 0..3 {
            world.deliver();
        }
        world.sync_all();
        for _ in 0..40 {
            match world.rng.below(10) {
                0 => world.deliver(),
                1..=4 => world.act(),
                5 | 6 => world.replay(true, interference),
                7 if interference => world.other_client(),
                _ => {
                    let paths: Vec<String> = world.ids.keys().cloned().collect();
                    let path = paths[world.rng.below(paths.len())].clone();
                    world.sync(&path);
                }
            }
            world.check();
        }
        if interference || gmail {
            return world.settle();
        }
        // Fetch what is new first, so that only the queue is left to run.
        world.sync_all();
        let wanted = world.visible();
        world.settle();
        assert_eq!(
            world.visible(),
            wanted,
            "the server did not end up as the user left it"
        );
    }));
    if let Err(panic) = result {
        eprintln!(
            "seed {seed}, gmail {gmail}, interference {interference}\n{}",
            world.log.join("\n")
        );
        std::panic::resume_unwind(panic);
    }
}

fn seeds() -> std::ops::Range<u64> {
    let count = std::env::var("OPENTELEX_SEEDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(40);
    1..count + 1
}

#[test]
fn the_server_ends_up_as_the_user_left_it() {
    seeds().for_each(|seed| run(seed, false, false));
}

#[test]
fn the_store_ends_up_like_the_server() {
    seeds().for_each(|seed| run(seed, false, true));
}

#[test]
fn the_store_ends_up_like_gmail() {
    seeds().for_each(|seed| run(seed, true, seed % 2 == 0));
}
