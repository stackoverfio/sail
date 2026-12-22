//! Cache locale SQLite: cartelle, intestazioni e messaggi completi.
//! L'interfaccia legge sempre da qui, così l'app funziona anche offline;
//! `sync.rs` la tiene allineata con i server.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

use crate::mail::{Folder, Header};

pub struct Db {
    conn: Connection,
}

/// Una conversazione nella lista messaggi.
#[derive(Serialize, Clone, Debug)]
pub struct ThreadSummary {
    pub account: String,
    pub folder: String,
    pub thread_id: String,
    pub uid: u32,
    pub from_name: String,
    pub from_email: String,
    /// Mittenti distinti della conversazione, dal più recente.
    pub participants: Vec<String>,
    pub subject: String,
    pub date: i64,
    pub unread: bool,
    pub flagged: bool,
    pub has_attachments: bool,
    pub category: String,
    pub count: u32,
    /// Mittente segnato come prioritario.
    pub priority: bool,
    /// Mittente nuovo in attesa del Gatekeeper.
    pub pending: bool,
    pub muted: bool,
    /// Posticipata fino a (timestamp), 0 se no.
    pub snoozed_until: i64,
    /// Inizio del testo, per le righe di anteprima (vuoto finché il corpo non è in cache).
    pub preview: String,
}

/// Ricerca: parole libere più filtri in stile Gmail
/// (from: to: subject: is:unread is:pinned has:attachment).
#[derive(Default, Debug, Clone)]
pub struct Query {
    pub words: Vec<String>,
    pub from: Vec<String>,
    pub to: Vec<String>,
    pub subject: Vec<String>,
    pub unread: bool,
    pub pinned: bool,
    pub attachment: bool,
}

impl Query {
    pub fn parse(q: &str) -> Self {
        let mut out = Query::default();
        let mut rest = q.trim();
        while !rest.is_empty() {
            // Token, con eventuali virgolette: subject:"fattura marzo"
            let (tok, next) = if let Some(i) = rest.find(':').filter(|&i| !rest[..i].contains(' ')) {
                let after = &rest[i + 1..];
                if let Some(stripped) = after.strip_prefix('"') {
                    let end = stripped.find('"').unwrap_or(stripped.len());
                    (format!("{}:{}", &rest[..i], &stripped[..end]), stripped.get(end + 1..).unwrap_or(""))
                } else {
                    let end = rest.find(' ').unwrap_or(rest.len());
                    (rest[..end].to_string(), &rest[end..])
                }
            } else if let Some(stripped) = rest.strip_prefix('"') {
                let end = stripped.find('"').unwrap_or(stripped.len());
                (stripped[..end].to_string(), stripped.get(end + 1..).unwrap_or(""))
            } else {
                let end = rest.find(' ').unwrap_or(rest.len());
                (rest[..end].to_string(), &rest[end..])
            };
            rest = next.trim_start();
            let t = tok.to_lowercase();
            match t.split_once(':') {
                Some(("from" | "da", v)) => out.from.push(v.into()),
                Some(("to" | "a", v)) => out.to.push(v.into()),
                Some(("subject" | "oggetto", v)) => out.subject.push(v.into()),
                Some(("is", "unread" | "nonletto" | "nonlette")) => out.unread = true,
                Some(("is", "pinned" | "flagged" | "fissate" | "contrassegnate")) => out.pinned = true,
                Some(("has", "attachment" | "attachments" | "allegati" | "allegato")) => out.attachment = true,
                _ if !t.is_empty() => out.words.push(t),
                _ => {}
            }
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty() && self.from.is_empty() && self.to.is_empty() && self.subject.is_empty() && !self.unread && !self.pinned && !self.attachment
    }
}

/// Opzioni della lista conversazioni.
#[derive(Default)]
pub struct ListOpts {
    pub group: bool,
    pub offset: usize,
    pub limit: usize,
    pub query: Query,
    /// UID trovati dalla ricerca sul server, per (account, cartella).
    pub server_hits: HashMap<(String, String), HashSet<u32>>,
    /// Mostra anche le conversazioni posticipate (vista Posticipati / ricerca).
    pub include_snoozed: bool,
    /// Solo le posticipate.
    pub only_snoozed: bool,
    pub gatekeeper: bool,
    pub my_addresses: Vec<String>,
}

/// Messaggio di una conversazione, con la cartella in cui si trova.
#[derive(Clone, Debug)]
pub struct ThreadMember {
    pub folder: String,
    pub role: String,
    pub uid: u32,
    pub message_id: String,
    pub date: i64,
    pub seen: bool,
    pub flagged: bool,
}

fn e(x: rusqlite::Error) -> String {
    format!("Errore della cache locale: {x}")
}

impl Db {
    pub fn open(path: &Path) -> Result<Self, String> {
        let conn = Connection::open(path).map_err(e)?;
        // La cache può essere aperta da due processi (l'app e `sail --mcp`): chi trova
        // il database occupato aspetta invece di fallire subito.
        conn.busy_timeout(std::time::Duration::from_secs(5)).map_err(e)?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             CREATE TABLE IF NOT EXISTS folders(
                account TEXT, name TEXT, display TEXT, role TEXT, depth INTEGER,
                uidvalidity INTEGER DEFAULT 0, PRIMARY KEY(account, name));
             CREATE TABLE IF NOT EXISTS messages(
                account TEXT, folder TEXT, uid INTEGER, message_id TEXT, thread_id TEXT,
                from_name TEXT, from_email TEXT, to_list TEXT, subject TEXT, date INTEGER,
                seen INTEGER, flagged INTEGER, has_attachments INTEGER, category TEXT,
                PRIMARY KEY(account, folder, uid));
             CREATE INDEX IF NOT EXISTS idx_messages_thread ON messages(account, thread_id);
             CREATE INDEX IF NOT EXISTS idx_messages_date ON messages(account, folder, date);
             CREATE TABLE IF NOT EXISTS bodies(
                account TEXT, folder TEXT, uid INTEGER, raw BLOB,
                PRIMARY KEY(account, folder, uid));
             CREATE TABLE IF NOT EXISTS texts(
                account TEXT, folder TEXT, uid INTEGER, text TEXT,
                PRIMARY KEY(account, folder, uid));
             CREATE TABLE IF NOT EXISTS snoozed(
                account TEXT, thread_id TEXT, folder TEXT, until INTEGER,
                PRIMARY KEY(account, thread_id));
             CREATE TABLE IF NOT EXISTS muted(
                account TEXT, thread_id TEXT, PRIMARY KEY(account, thread_id));
             CREATE TABLE IF NOT EXISTS senders(email TEXT PRIMARY KEY, status TEXT);
             CREATE TABLE IF NOT EXISTS scheduled(
                id TEXT PRIMARY KEY, account TEXT, payload TEXT, send_at INTEGER, error TEXT DEFAULT '');
             CREATE TABLE IF NOT EXISTS followups(
                account TEXT, message_id TEXT, subject TEXT, due INTEGER, sent_at INTEGER,
                PRIMARY KEY(account, message_id));
             CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT);",
        )
        .map_err(e)?;
        Ok(Db { conn })
    }

    // ------------------------------------------------------------ cartelle

    pub fn replace_folders(&mut self, account: &str, folders: &[Folder]) -> Result<(), String> {
        let tx = self.conn.transaction().map_err(e)?;
        {
            let names: Vec<&str> = folders.iter().map(|f| f.name.as_str()).collect();
            // Cartelle sparite dal server: via anche i loro messaggi.
            let mut stale = Vec::new();
            {
                let mut st = tx.prepare("SELECT name FROM folders WHERE account=?1").map_err(e)?;
                let rows = st.query_map(params![account], |r| r.get::<_, String>(0)).map_err(e)?;
                for r in rows.flatten() {
                    if !names.contains(&r.as_str()) {
                        stale.push(r);
                    }
                }
            }
            for name in stale {
                tx.execute("DELETE FROM folders WHERE account=?1 AND name=?2", params![account, name]).map_err(e)?;
                tx.execute("DELETE FROM messages WHERE account=?1 AND folder=?2", params![account, name]).map_err(e)?;
                tx.execute("DELETE FROM bodies WHERE account=?1 AND folder=?2", params![account, name]).map_err(e)?;
            }
            let mut ins = tx
                .prepare(
                    "INSERT INTO folders(account,name,display,role,depth) VALUES(?1,?2,?3,?4,?5)
                     ON CONFLICT(account,name) DO UPDATE SET display=excluded.display, role=excluded.role, depth=excluded.depth",
                )
                .map_err(e)?;
            for f in folders {
                ins.execute(params![account, f.name, f.display, f.role, f.depth as i64]).map_err(e)?;
            }
        }
        tx.commit().map_err(e)
    }

    pub fn folders(&self, account: Option<&str>) -> Result<Vec<Folder>, String> {
        let mut st = self
            .conn
            .prepare("SELECT account,name,display,role,depth FROM folders WHERE (?1 IS NULL OR account=?1)")
            .map_err(e)?;
        let rows = st
            .query_map(params![account], |r| {
                Ok(Folder {
                    account: r.get(0)?,
                    name: r.get(1)?,
                    display: r.get(2)?,
                    role: r.get(3)?,
                    depth: r.get::<_, i64>(4)? as usize,
                })
            })
            .map_err(e)?;
        let mut v: Vec<Folder> = rows.flatten().collect();
        v.sort_by(|a, b| {
            crate::mail::role_rank(&a.role)
                .cmp(&crate::mail::role_rank(&b.role))
                .then(a.name.cmp(&b.name))
        });
        Ok(v)
    }

    pub fn folder_for_role(&self, account: &str, role: &str) -> Option<String> {
        self.conn
            .query_row(
                "SELECT name FROM folders WHERE account=?1 AND role=?2 LIMIT 1",
                params![account, role],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
    }

    pub fn uidvalidity(&self, account: &str, folder: &str) -> u32 {
        self.conn
            .query_row(
                "SELECT uidvalidity FROM folders WHERE account=?1 AND name=?2",
                params![account, folder],
                |r| r.get::<_, i64>(0),
            )
            .map(|v| v as u32)
            .unwrap_or(0)
    }

    /// UIDVALIDITY cambiato: gli UID in cache non valgono più, si ricomincia da zero.
    pub fn reset_folder(&mut self, account: &str, folder: &str, uidvalidity: u32) -> Result<(), String> {
        self.conn.execute("DELETE FROM messages WHERE account=?1 AND folder=?2", params![account, folder]).map_err(e)?;
        self.conn.execute("DELETE FROM bodies WHERE account=?1 AND folder=?2", params![account, folder]).map_err(e)?;
        self.conn.execute("DELETE FROM texts WHERE account=?1 AND folder=?2", params![account, folder]).map_err(e)?;
        self.conn
            .execute(
                "UPDATE folders SET uidvalidity=?3 WHERE account=?1 AND name=?2",
                params![account, folder, uidvalidity as i64],
            )
            .map_err(e)?;
        Ok(())
    }

    // ------------------------------------------------------------ messaggi

    pub fn uid_bounds(&self, account: &str, folder: &str) -> (u32, u32) {
        self.conn
            .query_row(
                "SELECT IFNULL(MIN(uid),0), IFNULL(MAX(uid),0) FROM messages WHERE account=?1 AND folder=?2",
                params![account, folder],
                |r| Ok((r.get::<_, i64>(0)? as u32, r.get::<_, i64>(1)? as u32)),
            )
            .unwrap_or((0, 0))
    }

    pub fn insert_headers(&mut self, account: &str, folder: &str, headers: &[Header]) -> Result<(), String> {
        let tx = self.conn.transaction().map_err(e)?;
        {
            let mut st = tx
                .prepare(
                    "INSERT OR REPLACE INTO messages(account,folder,uid,message_id,thread_id,from_name,from_email,
                     to_list,subject,date,seen,flagged,has_attachments,category)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
                )
                .map_err(e)?;
            for h in headers {
                st.execute(params![
                    account, folder, h.uid, h.message_id, h.thread_id, h.from_name, h.from_email, h.to,
                    h.subject, h.date, h.seen, h.flagged, h.has_attachments, h.category
                ])
                .map_err(e)?;
            }
        }
        tx.commit().map_err(e)
    }

    /// Allinea flag ed eliminazioni con lo stato del server (UID >= `from_uid`).
    pub fn apply_flags(&mut self, account: &str, folder: &str, from_uid: u32, server: &[(u32, bool, bool)]) -> Result<(), String> {
        let map: HashMap<u32, (bool, bool)> = server.iter().map(|(u, s, f)| (*u, (*s, *f))).collect();
        let tx = self.conn.transaction().map_err(e)?;
        {
            let cached: Vec<(u32, bool, bool)> = {
                let mut st = tx
                    .prepare("SELECT uid,seen,flagged FROM messages WHERE account=?1 AND folder=?2 AND uid>=?3")
                    .map_err(e)?;
                let rows = st
                    .query_map(params![account, folder, from_uid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .map_err(e)?;
                rows.flatten().collect()
            };
            for (uid, seen, flagged) in cached {
                match map.get(&uid) {
                    None => {
                        tx.execute("DELETE FROM messages WHERE account=?1 AND folder=?2 AND uid=?3", params![account, folder, uid]).map_err(e)?;
                        tx.execute("DELETE FROM bodies WHERE account=?1 AND folder=?2 AND uid=?3", params![account, folder, uid]).map_err(e)?;
                        tx.execute("DELETE FROM texts WHERE account=?1 AND folder=?2 AND uid=?3", params![account, folder, uid]).map_err(e)?;
                    }
                    Some(&(s, f)) if s != seen || f != flagged => {
                        tx.execute(
                            "UPDATE messages SET seen=?4, flagged=?5 WHERE account=?1 AND folder=?2 AND uid=?3",
                            params![account, folder, uid, s, f],
                        )
                        .map_err(e)?;
                    }
                    _ => {}
                }
            }
        }
        tx.commit().map_err(e)
    }

    pub fn set_flags_local(&self, account: &str, folder: &str, uids: &[u32], column: &str, value: bool) -> Result<(), String> {
        let col = if column == "seen" { "seen" } else { "flagged" };
        for uid in uids {
            self.conn
                .execute(
                    &format!("UPDATE messages SET {col}=?4 WHERE account=?1 AND folder=?2 AND uid=?3"),
                    params![account, folder, uid, value],
                )
                .map_err(e)?;
        }
        Ok(())
    }

    pub fn remove_local(&self, account: &str, folder: &str, uids: &[u32]) -> Result<(), String> {
        for uid in uids {
            self.conn.execute("DELETE FROM messages WHERE account=?1 AND folder=?2 AND uid=?3", params![account, folder, uid]).map_err(e)?;
            self.conn.execute("DELETE FROM bodies WHERE account=?1 AND folder=?2 AND uid=?3", params![account, folder, uid]).map_err(e)?;
            self.conn.execute("DELETE FROM texts WHERE account=?1 AND folder=?2 AND uid=?3", params![account, folder, uid]).map_err(e)?;
        }
        Ok(())
    }

    /// Lista per una o più cartelle (inbox unificata = più coppie account/cartella).
    /// Con `group` le righe sono raggruppate per conversazione.
    pub fn list(&self, sources: &[(String, String)], o: &ListOpts) -> Result<Vec<ThreadSummary>, String> {
        let now = now();
        let snoozed = self.snoozed_map()?;
        let muted = self.muted_set()?;
        let senders = self.sender_map()?;
        let known = if o.gatekeeper { self.contacted_addresses(&o.my_addresses)? } else { HashSet::new() };
        let q = &o.query;
        let want = (o.offset + o.limit).max(1);

        let mut rows: Vec<ThreadSummary> = Vec::new();
        let mut seen_ids: HashSet<(String, String)> = HashSet::new();
        for (account, folder) in sources {
            let mut sql = String::from(
                "SELECT m.uid,m.thread_id,m.from_name,m.from_email,m.subject,m.date,m.seen,m.flagged,m.has_attachments,m.category,m.message_id,substr(IFNULL(t.text,''),1,600)
                 FROM messages m LEFT JOIN texts t ON t.account=m.account AND t.folder=m.folder AND t.uid=m.uid
                 WHERE m.account=?1 AND m.folder=?2",
            );
            let mut args: Vec<String> = vec![account.clone(), folder.clone()];
            let mut like = |sql: &mut String, cols: &[&str], v: &str| {
                args.push(format!("%{}%", v.to_lowercase()));
                let n = args.len();
                let parts: Vec<String> = cols.iter().map(|c| format!("lower({c}) LIKE ?{n}")).collect();
                sql.push_str(&format!(" AND ({})", parts.join(" OR ")));
            };
            for v in &q.from {
                like(&mut sql, &["m.from_name", "m.from_email"], v);
            }
            for v in &q.to {
                like(&mut sql, &["m.to_list"], v);
            }
            for v in &q.subject {
                like(&mut sql, &["m.subject"], v);
            }
            let hits = o.server_hits.get(&(account.clone(), folder.clone()));
            if q.unread {
                sql.push_str(" AND m.seen=0");
            }
            if q.pinned {
                sql.push_str(" AND m.flagged=1");
            }
            if q.attachment {
                sql.push_str(" AND m.has_attachments=1");
            }
            // Parole libere: in mittente, destinatari, oggetto e testo dei messaggi in cache,
            // oppure trovate dalla ricerca sul server.
            let mut word_sql = Vec::new();
            for w in &q.words {
                args.push(format!("%{w}%"));
                let n = args.len();
                word_sql.push(format!(
                    "(lower(m.subject) LIKE ?{n} OR lower(m.from_name) LIKE ?{n} OR lower(m.from_email) LIKE ?{n} OR lower(m.to_list) LIKE ?{n} OR IFNULL(t.text,'') LIKE ?{n})"
                ));
            }
            if !word_sql.is_empty() {
                let local = word_sql.join(" AND ");
                match hits.filter(|h| !h.is_empty()) {
                    Some(h) => {
                        let list = h.iter().map(|u| u.to_string()).collect::<Vec<_>>().join(",");
                        sql.push_str(&format!(" AND (({local}) OR m.uid IN ({list}))"));
                    }
                    None => sql.push_str(&format!(" AND ({local})")),
                }
            }
            sql.push_str(&format!(" ORDER BY m.date DESC LIMIT {}", want * 6 + 50));
            let mut st = self.conn.prepare(&sql).map_err(e)?;
            let it = st
                .query_map(rusqlite::params_from_iter(args.iter()), |r| {
                    let seen: bool = r.get(6)?;
                    let mid: String = r.get::<_, Option<String>>(10)?.unwrap_or_default();
                    Ok((mid, ThreadSummary {
                        account: account.clone(),
                        folder: folder.clone(),
                        uid: r.get(0)?,
                        thread_id: r.get(1)?,
                        from_name: r.get(2)?,
                        from_email: r.get(3)?,
                        participants: vec![],
                        subject: r.get(4)?,
                        date: r.get(5)?,
                        unread: !seen,
                        flagged: r.get(7)?,
                        has_attachments: r.get(8)?,
                        category: r.get(9)?,
                        count: 1,
                        priority: false,
                        pending: false,
                        muted: false,
                        snoozed_until: 0,
                        preview: preview_of(&r.get::<_, String>(11)?),
                    }))
                })
                .map_err(e)?;
            // Lo stesso messaggio in più cartelle (es. Gmail "Tutti i messaggi") conta una volta.
            for (mid, t) in it.flatten() {
                if mid.is_empty() || seen_ids.insert((account.clone(), mid)) {
                    rows.push(t);
                }
            }
        }
        rows.sort_by(|a, b| b.date.cmp(&a.date));

        let mut out: Vec<ThreadSummary> = if !o.group {
            rows.into_iter()
                .map(|mut t| {
                    t.participants = vec![display_name(&t.from_name, &t.from_email)];
                    t
                })
                .collect()
        } else {
            let mut order: Vec<(String, String)> = Vec::new();
            let mut map: HashMap<(String, String), ThreadSummary> = HashMap::new();
            for t in rows {
                let key = (t.account.clone(), t.thread_id.clone());
                let name = display_name(&t.from_name, &t.from_email);
                match map.get_mut(&key) {
                    Some(acc) => {
                        acc.count += 1;
                        if acc.preview.is_empty() {
                            acc.preview = t.preview.clone();
                        }
                        acc.unread |= t.unread;
                        acc.flagged |= t.flagged;
                        acc.has_attachments |= t.has_attachments;
                        if !acc.participants.contains(&name) {
                            acc.participants.push(name);
                        }
                    }
                    None => {
                        let mut t = t;
                        t.participants = vec![name];
                        order.push(key.clone());
                        map.insert(key, t);
                    }
                }
            }
            order.into_iter().filter_map(|k| map.remove(&k)).collect()
        };

        for t in out.iter_mut() {
            let key = (t.account.clone(), t.thread_id.clone());
            t.snoozed_until = snoozed.get(&key).copied().filter(|&u| u > now).unwrap_or(0);
            t.muted = muted.contains(&key);
            let from = t.from_email.to_lowercase();
            let status = senders.get(&from).map(|s| s.as_str()).unwrap_or("");
            t.priority = status == "priority";
            t.pending = o.gatekeeper
                && status.is_empty()
                && t.category == "people"
                && !from.is_empty()
                && !known.contains(&from)
                && !o.my_addresses.contains(&from);
        }
        out.retain(|t| senders.get(&t.from_email.to_lowercase()).map(|s| s != "blocked").unwrap_or(true) || !q.is_empty());
        if o.only_snoozed {
            out.retain(|t| t.snoozed_until > 0);
        } else if !o.include_snoozed {
            out.retain(|t| t.snoozed_until == 0);
        }
        if !o.group {
            for t in out.iter_mut() {
                t.thread_id = format!("uid:{}", t.uid);
            }
        }
        Ok(out.into_iter().skip(o.offset).take(o.limit).collect())
    }

    // ------------------------------------------------------------ posticipate, silenziate, mittenti

    pub fn snooze(&self, account: &str, thread_id: &str, folder: &str, until: i64) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT OR REPLACE INTO snoozed(account,thread_id,folder,until) VALUES(?1,?2,?3,?4)",
                params![account, thread_id, folder, until],
            )
            .map_err(e)?;
        Ok(())
    }

    pub fn unsnooze(&self, account: &str, thread_id: &str) -> Result<(), String> {
        self.conn.execute("DELETE FROM snoozed WHERE account=?1 AND thread_id=?2", params![account, thread_id]).map_err(e)?;
        Ok(())
    }

    /// Posticipate scadute: (account, thread_id, cartella). Vengono tolte dalla tabella.
    pub fn take_due_snoozes(&self) -> Result<Vec<(String, String, String)>, String> {
        let now = now();
        let mut st = self.conn.prepare("SELECT account,thread_id,folder FROM snoozed WHERE until<=?1").map_err(e)?;
        let rows: Vec<(String, String, String)> =
            st.query_map(params![now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(e)?.flatten().collect();
        self.conn.execute("DELETE FROM snoozed WHERE until<=?1", params![now]).map_err(e)?;
        Ok(rows)
    }

    /// Sorgenti (account, cartella) delle conversazioni posticipate.
    pub fn snoozed_sources(&self) -> Result<Vec<(String, String)>, String> {
        let mut st = self.conn.prepare("SELECT DISTINCT account, folder FROM snoozed").map_err(e)?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(e)?;
        Ok(rows.flatten().collect())
    }

    /// Tutte le posticipate: (account, conversazione, cartella, fino a).
    pub fn snoozes(&self) -> Result<Vec<(String, String, String, i64)>, String> {
        let mut st = self.conn.prepare("SELECT account,thread_id,folder,until FROM snoozed").map_err(e)?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(e)?;
        Ok(rows.flatten().collect())
    }

    fn snoozed_map(&self) -> Result<HashMap<(String, String), i64>, String> {
        let mut st = self.conn.prepare("SELECT account,thread_id,until FROM snoozed").map_err(e)?;
        let rows = st.query_map([], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?))).map_err(e)?;
        Ok(rows.flatten().collect())
    }

    pub fn set_muted(&self, account: &str, thread_id: &str, on: bool) -> Result<(), String> {
        if on {
            self.conn.execute("INSERT OR IGNORE INTO muted(account,thread_id) VALUES(?1,?2)", params![account, thread_id]).map_err(e)?;
        } else {
            self.conn.execute("DELETE FROM muted WHERE account=?1 AND thread_id=?2", params![account, thread_id]).map_err(e)?;
        }
        Ok(())
    }

    pub fn muted_set(&self) -> Result<HashSet<(String, String)>, String> {
        let mut st = self.conn.prepare("SELECT account,thread_id FROM muted").map_err(e)?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(e)?;
        Ok(rows.flatten().collect())
    }

    /// Stato di un mittente: allowed | priority | blocked ("" per toglierlo).
    pub fn set_sender(&self, email: &str, status: &str) -> Result<(), String> {
        let email = email.to_lowercase();
        if status.is_empty() {
            self.conn.execute("DELETE FROM senders WHERE email=?1", params![email]).map_err(e)?;
        } else {
            self.conn
                .execute("INSERT OR REPLACE INTO senders(email,status) VALUES(?1,?2)", params![email, status])
                .map_err(e)?;
        }
        Ok(())
    }

    pub fn sender_map(&self) -> Result<HashMap<String, String>, String> {
        let mut st = self.conn.prepare("SELECT email,status FROM senders").map_err(e)?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(e)?;
        Ok(rows.flatten().collect())
    }

    /// Gatekeeper attivato la prima volta: i mittenti già in cache sono considerati approvati.
    pub fn seed_known_senders(&self) -> Result<(), String> {
        if self.meta("gatekeeper_seeded").is_some() {
            return Ok(());
        }
        self.conn
            .execute(
                "INSERT OR IGNORE INTO senders(email,status) SELECT DISTINCT lower(from_email),'allowed' FROM messages WHERE from_email<>''",
                [],
            )
            .map_err(e)?;
        self.set_meta("gatekeeper_seeded", "1")
    }

    /// Indirizzi a cui si è scritto (dalle cartelle Inviati): non passano dal Gatekeeper.
    fn contacted_addresses(&self, mine: &[String]) -> Result<HashSet<String>, String> {
        let mut st = self
            .conn
            .prepare("SELECT m.to_list FROM messages m JOIN folders f ON f.account=m.account AND f.name=m.folder WHERE f.role='sent'")
            .map_err(e)?;
        let mut out = HashSet::new();
        for list in st.query_map([], |r| r.get::<_, String>(0)).map_err(e)?.flatten() {
            for a in list.split(',') {
                let a = a.trim();
                let addr = a.rsplit_once('<').map(|(_, x)| x.trim_end_matches('>')).unwrap_or(a).trim().to_lowercase();
                if !addr.is_empty() && !mine.contains(&addr) {
                    out.insert(addr);
                }
            }
        }
        Ok(out)
    }

    /// Mittenti in attesa: (email, nome, conversazioni) per il Gatekeeper.
    pub fn pending_senders(&self, sources: &[(String, String)], mine: &[String]) -> Result<Vec<(String, String, u32)>, String> {
        let senders = self.sender_map()?;
        let known = self.contacted_addresses(mine)?;
        let mut counts: HashMap<String, (String, u32)> = HashMap::new();
        for (account, folder) in sources {
            let mut st = self
                .conn
                .prepare("SELECT lower(from_email), from_name FROM messages WHERE account=?1 AND folder=?2 AND category='people' AND from_email<>''")
                .map_err(e)?;
            for (em, name) in st.query_map(params![account, folder], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(e)?.flatten() {
                if senders.contains_key(&em) || known.contains(&em) || mine.contains(&em) {
                    continue;
                }
                let c = counts.entry(em).or_insert((name, 0));
                c.1 += 1;
            }
        }
        let mut v: Vec<(String, String, u32)> = counts.into_iter().map(|(k, (n, c))| (k, n, c)).collect();
        v.sort_by(|a, b| b.2.cmp(&a.2));
        Ok(v)
    }

    /// Messaggi in cache di un mittente in una cartella: (uid).
    pub fn uids_from_sender(&self, account: &str, folder: &str, email: &str) -> Result<Vec<u32>, String> {
        let mut st = self
            .conn
            .prepare("SELECT uid FROM messages WHERE account=?1 AND folder=?2 AND lower(from_email)=?3")
            .map_err(e)?;
        let rows = st.query_map(params![account, folder, email.to_lowercase()], |r| r.get(0)).map_err(e)?;
        Ok(rows.flatten().collect())
    }

    // ------------------------------------------------------------ contatti

    /// Suggerimenti per i destinatari: indirizzi visti in cache, i più frequenti prima.
    pub fn contacts(&self, prefix: &str, limit: usize) -> Result<Vec<(String, String)>, String> {
        let p = prefix.trim().to_lowercase();
        let mut freq: HashMap<String, (String, u32)> = HashMap::new();
        let mut add = |email: &str, name: &str, w: u32| {
            let email = email.trim().to_lowercase();
            if email.is_empty() || !email.contains('@') {
                return;
            }
            let ent = freq.entry(email).or_insert((String::new(), 0));
            if ent.0.is_empty() && !name.trim().is_empty() {
                ent.0 = name.trim().trim_matches('"').to_string();
            }
            ent.1 += w;
        };
        let like = format!("%{p}%");
        let mut st = self
            .conn
            .prepare("SELECT from_email, from_name FROM messages WHERE category='people' AND (lower(from_email) LIKE ?1 OR lower(from_name) LIKE ?1) LIMIT 3000")
            .map_err(e)?;
        for (em, n) in st.query_map(params![like], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(e)?.flatten() {
            add(&em, &n, 1);
        }
        // Chi ha ricevuto una nostra email pesa di più.
        let mut st = self
            .conn
            .prepare("SELECT m.to_list FROM messages m JOIN folders f ON f.account=m.account AND f.name=m.folder WHERE f.role='sent' AND lower(m.to_list) LIKE ?1 LIMIT 3000")
            .map_err(e)?;
        for list in st.query_map(params![like], |r| r.get::<_, String>(0)).map_err(e)?.flatten() {
            for a in list.split(',') {
                let a = a.trim();
                match a.rsplit_once('<') {
                    Some((n, em)) => add(em.trim_end_matches('>'), n, 3),
                    None => add(a, "", 3),
                }
            }
        }
        let mut v: Vec<(String, String, u32)> = freq
            .into_iter()
            .filter(|(em, (n, _))| em.contains(&p) || n.to_lowercase().contains(&p))
            .map(|(em, (n, c))| (em, n, c))
            .collect();
        v.sort_by(|a, b| b.2.cmp(&a.2));
        Ok(v.into_iter().take(limit).map(|(em, n, _)| (n, em)).collect())
    }

    // ------------------------------------------------------------ invii programmati e follow-up

    pub fn schedule(&self, id: &str, account: &str, payload: &str, send_at: i64) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT OR REPLACE INTO scheduled(id,account,payload,send_at,error) VALUES(?1,?2,?3,?4,'')",
                params![id, account, payload, send_at],
            )
            .map_err(e)?;
        Ok(())
    }

    pub fn unschedule(&self, id: &str) -> Result<(), String> {
        self.conn.execute("DELETE FROM scheduled WHERE id=?1", params![id]).map_err(e)?;
        Ok(())
    }

    pub fn schedule_error(&self, id: &str, err: &str) -> Result<(), String> {
        self.conn.execute("UPDATE scheduled SET error=?2 WHERE id=?1", params![id, err]).map_err(e)?;
        Ok(())
    }

    /// (id, account, payload, send_at, errore)
    pub fn scheduled(&self, due_only: bool) -> Result<Vec<(String, String, String, i64, String)>, String> {
        let sql = if due_only {
            "SELECT id,account,payload,send_at,error FROM scheduled WHERE send_at<=?1 AND error='' ORDER BY send_at"
        } else {
            "SELECT id,account,payload,send_at,error FROM scheduled WHERE ?1=?1 ORDER BY send_at"
        };
        let mut st = self.conn.prepare(sql).map_err(e)?;
        let rows = st
            .query_map(params![now()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
            .map_err(e)?;
        Ok(rows.flatten().collect())
    }

    pub fn add_followup(&self, account: &str, message_id: &str, subject: &str, due: i64) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT OR REPLACE INTO followups(account,message_id,subject,due,sent_at) VALUES(?1,?2,?3,?4,?5)",
                params![account, message_id, subject, due, now()],
            )
            .map_err(e)?;
        Ok(())
    }

    /// Follow-up scaduti senza risposta: (account, message_id, oggetto). Vengono tolti.
    pub fn take_due_followups(&self) -> Result<Vec<(String, String, String, bool)>, String> {
        let now = now();
        let mut st = self.conn.prepare("SELECT account,message_id,subject,sent_at FROM followups WHERE due<=?1").map_err(e)?;
        let due: Vec<(String, String, String, i64)> =
            st.query_map(params![now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(e)?.flatten().collect();
        self.conn.execute("DELETE FROM followups WHERE due<=?1", params![now]).map_err(e)?;
        let mut out = Vec::new();
        for (account, mid, subject, sent_at) in due {
            // Risposta = un messaggio della stessa conversazione, arrivato dopo, da qualcun altro.
            let bare = mid.trim_matches(['<', '>']).to_string();
            let answered: i64 = self
                .conn
                .query_row(
                    "SELECT COUNT(*) FROM messages a JOIN messages b ON b.account=a.account AND b.thread_id=a.thread_id
                     WHERE a.account=?1 AND (a.message_id=?2 OR a.message_id=?3) AND b.date>?4 AND lower(b.from_email)<>lower(?1)",
                    params![account, bare, mid, sent_at],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            out.push((account, mid, subject, answered > 0));
        }
        Ok(out)
    }

    pub fn thread_of_message(&self, account: &str, message_id: &str) -> Option<(String, String)> {
        let bare = message_id.trim_matches(['<', '>']);
        self.conn
            .query_row(
                "SELECT folder, thread_id FROM messages WHERE account=?1 AND (message_id=?2 OR message_id=?3) LIMIT 1",
                params![account, bare, message_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten()
    }

    pub fn meta(&self, key: &str) -> Option<String> {
        self.conn.query_row("SELECT value FROM meta WHERE key=?1", params![key], |r| r.get(0)).optional().ok().flatten()
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<(), String> {
        self.conn.execute("INSERT OR REPLACE INTO meta(key,value) VALUES(?1,?2)", params![key, value]).map_err(e)?;
        Ok(())
    }

    /// Testo semplice di un messaggio, per la ricerca nel corpo.
    pub fn store_text(&self, account: &str, folder: &str, uid: u32, text: &str) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT OR REPLACE INTO texts(account,folder,uid,text) VALUES(?1,?2,?3,?4)",
                params![account, folder, uid, text.to_lowercase()],
            )
            .map_err(e)?;
        Ok(())
    }

    /// UID in cache senza testo indicizzato (per scaricare i corpi in background).
    pub fn missing_texts(&self, account: &str, folder: &str, limit: usize) -> Result<Vec<u32>, String> {
        let mut st = self
            .conn
            .prepare(
                "SELECT m.uid FROM messages m LEFT JOIN texts t ON t.account=m.account AND t.folder=m.folder AND t.uid=m.uid
                 WHERE m.account=?1 AND m.folder=?2 AND t.uid IS NULL ORDER BY m.date DESC LIMIT ?3",
            )
            .map_err(e)?;
        let rows = st.query_map(params![account, folder, limit as i64], |r| r.get(0)).map_err(e)?;
        Ok(rows.flatten().collect())
    }

    pub fn has_uid(&self, account: &str, folder: &str, uid: u32) -> bool {
        self.conn
            .query_row("SELECT 1 FROM messages WHERE account=?1 AND folder=?2 AND uid=?3", params![account, folder, uid], |_| Ok(()))
            .is_ok()
    }

    /// Tutti i messaggi di una conversazione, in ogni cartella dell'account.
    pub fn thread_members(&self, account: &str, thread_id: &str) -> Result<Vec<ThreadMember>, String> {
        let mut st = self
            .conn
            .prepare(
                "SELECT m.folder, IFNULL(f.role,''), m.uid, m.message_id, m.date, m.seen, m.flagged
                 FROM messages m LEFT JOIN folders f ON f.account=m.account AND f.name=m.folder
                 WHERE m.account=?1 AND m.thread_id=?2 ORDER BY m.date ASC",
            )
            .map_err(e)?;
        let rows = st
            .query_map(params![account, thread_id], |r| {
                Ok(ThreadMember {
                    folder: r.get(0)?,
                    role: r.get(1)?,
                    uid: r.get(2)?,
                    message_id: r.get(3)?,
                    date: r.get(4)?,
                    seen: r.get(5)?,
                    flagged: r.get(6)?,
                })
            })
            .map_err(e)?;
        Ok(rows.flatten().collect())
    }

    pub fn member(&self, account: &str, folder: &str, uid: u32) -> Result<Option<ThreadMember>, String> {
        self.conn
            .query_row(
                "SELECT m.folder, IFNULL(f.role,''), m.uid, m.message_id, m.date, m.seen, m.flagged
                 FROM messages m LEFT JOIN folders f ON f.account=m.account AND f.name=m.folder
                 WHERE m.account=?1 AND m.folder=?2 AND m.uid=?3",
                params![account, folder, uid],
                |r| {
                    Ok(ThreadMember {
                        folder: r.get(0)?,
                        role: r.get(1)?,
                        uid: r.get(2)?,
                        message_id: r.get(3)?,
                        date: r.get(4)?,
                        seen: r.get(5)?,
                        flagged: r.get(6)?,
                    })
                },
            )
            .optional()
            .map_err(e)
    }

    /// UID della conversazione dentro una cartella (per archiviare/eliminare tutta la conversazione).
    pub fn thread_uids_in_folder(&self, account: &str, folder: &str, thread_id: &str) -> Result<Vec<u32>, String> {
        if let Some(uid) = thread_id.strip_prefix("uid:") {
            return Ok(uid.parse().ok().into_iter().collect());
        }
        let mut st = self
            .conn
            .prepare("SELECT uid FROM messages WHERE account=?1 AND folder=?2 AND thread_id=?3 ORDER BY date ASC")
            .map_err(e)?;
        let rows = st.query_map(params![account, folder, thread_id], |r| r.get(0)).map_err(e)?;
        Ok(rows.flatten().collect())
    }

    pub fn unread_counts(&self) -> Result<Vec<(String, String, u32)>, String> {
        let mut st = self
            .conn
            .prepare("SELECT account, folder, COUNT(*) FROM messages WHERE seen=0 GROUP BY account, folder")
            .map_err(e)?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? as u32))).map_err(e)?;
        Ok(rows.flatten().collect())
    }

    // ------------------------------------------------------------ corpi

    pub fn body(&self, account: &str, folder: &str, uid: u32) -> Option<Vec<u8>> {
        self.conn
            .query_row(
                "SELECT raw FROM bodies WHERE account=?1 AND folder=?2 AND uid=?3",
                params![account, folder, uid],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
    }

    pub fn store_body(&self, account: &str, folder: &str, uid: u32, raw: &[u8]) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT OR REPLACE INTO bodies(account,folder,uid,raw) VALUES(?1,?2,?3,?4)",
                params![account, folder, uid, raw],
            )
            .map_err(e)?;
        Ok(())
    }

    // ------------------------------------------------------------ manutenzione

    pub fn remove_account(&self, account: &str) -> Result<(), String> {
        for t in ["folders", "messages", "bodies", "texts", "snoozed", "muted", "scheduled", "followups"] {
            self.conn.execute(&format!("DELETE FROM {t} WHERE account=?1"), params![account]).map_err(e)?;
        }
        Ok(())
    }

    pub fn clear(&self) -> Result<(), String> {
        self.conn
            .execute_batch("DELETE FROM messages; DELETE FROM bodies; DELETE FROM texts; UPDATE folders SET uidvalidity=0; VACUUM;")
            .map_err(e)
    }

    pub fn stats(&self) -> (u64, u64) {
        let count = |sql: &str| self.conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap_or(0) as u64;
        (count("SELECT COUNT(*) FROM messages"), count("SELECT COUNT(*) FROM bodies"))
    }
}

fn display_name(name: &str, email: &str) -> String {
    if !name.is_empty() {
        name.split_whitespace().next().unwrap_or(name).to_string()
    } else {
        email.split('@').next().unwrap_or(email).to_string()
    }
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Anteprima di una riga: salta le righe citate e le intestazioni "Il giorno … ha scritto:",
/// e comprime gli spazi.
pub fn preview_of(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('>') {
            continue;
        }
        let low = l.to_lowercase();
        if (low.starts_with("il ") || low.starts_with("on ")) && (low.ends_with("ha scritto:") || low.ends_with("wrote:")) {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&l.split_whitespace().collect::<Vec<_>>().join(" "));
        if out.chars().count() > 300 {
            break;
        }
    }
    out.chars().take(300).collect()
}
