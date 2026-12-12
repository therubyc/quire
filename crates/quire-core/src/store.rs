//! Lokaler Speicher (SQLite). Alles bleibt auf dem Gerät.

use crate::scanner::SenderMemory;
use crate::{err, Result};
use chrono::{TimeZone, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct Store {
    db: Arc<Mutex<Connection>>,
}

#[derive(Serialize, Clone, Debug)]
pub struct MessageRow {
    pub id: String,
    pub addr: String,
    pub name: String,
    pub subject: String,
    pub received: i64,
    pub snippet: String,
    pub status: String,
    pub read: bool,
    pub words: i64,
    pub tags: Vec<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct MessageFull {
    pub row: MessageRow,
    pub html: String,
    pub has_body: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct SenderRow {
    pub addr: String,
    pub name: String,
    pub status: String,
    pub rule: Option<String>,
    pub learned: Option<bool>,
    pub count: i64,
    pub subjects: Vec<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct Highlight {
    pub id: i64,
    pub msg_id: String,
    pub text: String,
    pub color: String,
    pub created: i64,
}

pub struct NewMessage<'a> {
    pub id: &'a str,
    pub addr: &'a str,
    pub name: &'a str,
    pub subject: &'a str,
    pub received: i64,
    pub snippet: &'a str,
    pub status: &'a str,
    /// Merkmale, die zur Einordnung geführt haben (JSON), für die Auswertung.
    pub feat: &'a str,
    /// Rohwerte der Abmelde-Header (leer, wenn es keine gibt).
    pub unsub: &'a str,
    pub unsub_post: &'a str,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS senders(addr TEXT PRIMARY KEY, name TEXT, rule TEXT, learned INTEGER);
CREATE TABLE IF NOT EXISTS history(addr TEXT NOT NULL, received INTEGER NOT NULL, UNIQUE(addr, received));
CREATE TABLE IF NOT EXISTS messages(
  id TEXT PRIMARY KEY, addr TEXT NOT NULL, name TEXT, subject TEXT, received INTEGER,
  snippet TEXT, status TEXT NOT NULL, html TEXT, text TEXT, words INTEGER DEFAULT 0,
  read INTEGER DEFAULT 0, feat TEXT);
CREATE INDEX IF NOT EXISTS messages_status ON messages(status, received DESC);
CREATE TABLE IF NOT EXISTS tags(msg_id TEXT NOT NULL, tag TEXT NOT NULL, PRIMARY KEY(msg_id, tag));
CREATE TABLE IF NOT EXISTS sender_tags(addr TEXT NOT NULL, tag TEXT NOT NULL, PRIMARY KEY(addr, tag));
CREATE TABLE IF NOT EXISTS highlights(
  id INTEGER PRIMARY KEY AUTOINCREMENT, msg_id TEXT NOT NULL, text TEXT NOT NULL,
  color TEXT NOT NULL, created INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS unsubscribed(addr TEXT PRIMARY KEY, at INTEGER NOT NULL, how TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
";

impl Store {
    pub fn open(path: &Path) -> Result<Store> {
        Self::init(Connection::open(path).map_err(err)?)
    }

    pub fn in_memory() -> Result<Store> {
        Self::init(Connection::open_in_memory().map_err(err)?)
    }

    fn init(conn: Connection) -> Result<Store> {
        conn.execute_batch(SCHEMA).map_err(err)?;
        // Ältere Datenbanken (v0.1) kennen die Spalte noch nicht; Fehler = gibt es schon.
        let _ = conn.execute("ALTER TABLE messages ADD COLUMN feat TEXT", []);
        let _ = conn.execute("ALTER TABLE messages ADD COLUMN unsub TEXT", []);
        let _ = conn.execute("ALTER TABLE messages ADD COLUMN unsub_post TEXT", []);
        Ok(Store { db: Arc::new(Mutex::new(conn)) })
    }

    fn c(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    // --- Einstellungen -------------------------------------------------------

    pub fn get_setting(&self, key: &str) -> Option<String> {
        self.c()
            .query_row("SELECT value FROM settings WHERE key=?1", [key], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.c()
            .execute(
                "INSERT INTO settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=?2",
                params![key, value],
            )
            .map_err(err)?;
        Ok(())
    }

    pub fn delete_setting(&self, key: &str) -> Result<()> {
        self.c().execute("DELETE FROM settings WHERE key=?1", [key]).map_err(err)?;
        Ok(())
    }

    // --- Absender-Gedächtnis -------------------------------------------------

    pub fn memory(&self) -> Result<SenderMemory> {
        let c = self.c();
        let mut mem = SenderMemory::default();
        let mut st = c.prepare("SELECT addr, rule, learned FROM senders").map_err(err)?;
        let rows = st
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<i64>>(2)?))
            })
            .map_err(err)?;
        for row in rows {
            let (addr, rule, learned) = row.map_err(err)?;
            match rule.as_deref() {
                Some("allow") => {
                    mem.allow.insert(addr.clone());
                }
                Some("block") => {
                    mem.block.insert(addr.clone());
                }
                _ => {}
            }
            if let Some(l) = learned {
                mem.learned.insert(addr, l != 0);
            }
        }
        let mut st = c.prepare("SELECT addr, received FROM history").map_err(err)?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))).map_err(err)?;
        for row in rows {
            let (addr, ts) = row.map_err(err)?;
            if let Some(dt) = Utc.timestamp_opt(ts, 0).single() {
                mem.history.entry(addr).or_default().push(dt);
            }
        }
        Ok(mem)
    }

    pub fn add_history(&self, addr: &str, received: i64) -> Result<()> {
        self.c()
            .execute("INSERT OR IGNORE INTO history(addr,received) VALUES(?1,?2)", params![addr, received])
            .map_err(err)?;
        Ok(())
    }

    /// Manuelle Regel: pattern ist "name@domain.de" oder "@domain.de".
    /// rule: "allow" | "block". Gibt es schon Mails, bekommen sie sofort den neuen Status.
    pub fn set_rule(&self, pattern: &str, rule: &str) -> Result<()> {
        let pattern = pattern.trim().to_lowercase();
        if !pattern.contains('@') {
            return Err("Bitte eine Adresse (name@domain.de) oder eine Domain (@domain.de) angeben.".into());
        }
        let status = if rule == "allow" { "stapel" } else { "ignorieren" };
        {
            let c = self.c();
            // Eine frühere Ja/Nein-Entscheidung für genau diese Adresse wird dadurch ersetzt.
            c.execute(
                "INSERT INTO senders(addr,rule) VALUES(?1,?2) ON CONFLICT(addr) DO UPDATE SET rule=?2, learned=NULL",
                params![pattern, rule],
            )
            .map_err(err)?;
        }
        self.apply_status(&pattern, status)
    }

    pub fn clear_rule(&self, pattern: &str) -> Result<()> {
        self.c().execute("UPDATE senders SET rule=NULL WHERE addr=?1", [pattern]).map_err(err)?;
        Ok(())
    }

    /// Entscheidung (aus „Zu prüfen“ oder späteres Umsortieren): ja/nein, wird gemerkt.
    pub fn set_learned(&self, addr: &str, is_newsletter: bool) -> Result<()> {
        {
            let c = self.c();
            // Eine bisherige Regel für genau diese Adresse würde sonst weiter gewinnen.
            c.execute(
                "INSERT INTO senders(addr,learned) VALUES(?1,?2) ON CONFLICT(addr) DO UPDATE SET learned=?2, rule=NULL",
                params![addr, is_newsletter as i64],
            )
            .map_err(err)?;
        }
        self.apply_status(addr, if is_newsletter { "stapel" } else { "ignorieren" })
    }

    fn apply_status(&self, pattern: &str, status: &str) -> Result<()> {
        let c = self.c();
        if let Some(domain) = pattern.strip_prefix('@') {
            c.execute(
                "UPDATE messages SET status=?1 WHERE addr LIKE '%@' || ?2",
                params![status, domain],
            )
        } else {
            c.execute("UPDATE messages SET status=?1 WHERE addr=?2", params![status, pattern])
        }
        .map_err(err)?;
        Ok(())
    }

    pub fn senders(&self) -> Result<Vec<SenderRow>> {
        let mut rows: Vec<SenderRow> = {
            let c = self.c();
            let mut st = c
                .prepare(
                    "SELECT m.addr, MAX(m.name), COUNT(*),
                            (SELECT status FROM messages x WHERE x.addr=m.addr ORDER BY received DESC LIMIT 1),
                            s.rule, s.learned
                     FROM messages m LEFT JOIN senders s ON s.addr=m.addr
                     GROUP BY m.addr ORDER BY COUNT(*) DESC",
                )
                .map_err(err)?;
            let r = st
                .query_map([], |r| {
                    Ok(SenderRow {
                        addr: r.get(0)?,
                        name: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        count: r.get(2)?,
                        status: r.get(3)?,
                        rule: r.get(4)?,
                        learned: r.get::<_, Option<i64>>(5)?.map(|l| l != 0),
                        subjects: vec![],
                    })
                })
                .map_err(err)?;
            r.collect::<std::result::Result<Vec<_>, _>>().map_err(err)?
        };
        let c = self.c();
        let mut st = c
            .prepare("SELECT DISTINCT subject FROM messages WHERE addr=?1 ORDER BY received DESC LIMIT 3")
            .map_err(err)?;
        for row in &mut rows {
            row.subjects = st
                .query_map([&row.addr], |r| r.get::<_, Option<String>>(0))
                .map_err(err)?
                .filter_map(|s| s.ok().flatten())
                .collect();
        }
        Ok(rows)
    }

    /// Regeln, die auf keine Mail passen (z. B. frisch hinzugefügte Domain), auch anzeigen.
    pub fn rules(&self) -> Result<Vec<(String, String)>> {
        let c = self.c();
        let mut st = c
            .prepare("SELECT addr, rule FROM senders WHERE rule IS NOT NULL ORDER BY addr")
            .map_err(err)?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(err)
    }

    // --- Mails ------------------------------------------------------------------

    pub fn known_ids(&self) -> Result<std::collections::HashSet<String>> {
        let c = self.c();
        let mut st = c.prepare("SELECT id FROM messages").map_err(err)?;
        let rows = st.query_map([], |r| r.get::<_, String>(0)).map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    /// Neu anlegen oder – beim „Neu einordnen“ – Status und Merkmale aktualisieren.
    /// Gelesen-Markierung, Text, Tags und Markierungen bleiben erhalten.
    pub fn insert_message(&self, m: &NewMessage) -> Result<()> {
        self.c()
            .execute(
                "INSERT INTO messages(id,addr,name,subject,received,snippet,status,feat,unsub,unsub_post)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
                 ON CONFLICT(id) DO UPDATE SET status=?7, snippet=?6, name=?3, subject=?4, feat=?8,
                   unsub=COALESCE(NULLIF(?9,''), unsub), unsub_post=COALESCE(NULLIF(?10,''), unsub_post)",
                params![m.id, m.addr, m.name, m.subject, m.received, m.snippet, m.status, m.feat, m.unsub, m.unsub_post],
            )
            .map_err(err)?;
        // Standard-Tags des Absenders übernehmen
        self.c()
            .execute(
                "INSERT OR IGNORE INTO tags(msg_id,tag) SELECT ?1, tag FROM sender_tags WHERE addr=?2",
                params![m.id, m.addr],
            )
            .map_err(err)?;
        Ok(())
    }

    pub fn set_body(&self, id: &str, html: &str, text: &str, words: usize) -> Result<()> {
        self.c()
            .execute(
                "UPDATE messages SET html=?2, text=?3, words=?4 WHERE id=?1",
                params![id, html, text, words as i64],
            )
            .map_err(err)?;
        Ok(())
    }

    pub fn has_body(&self, id: &str) -> bool {
        self.c()
            .query_row("SELECT html IS NOT NULL AND html != '' FROM messages WHERE id=?1", [id], |r| r.get(0))
            .unwrap_or(false)
    }

    pub fn list(&self, status: &str, tag: Option<&str>) -> Result<Vec<MessageRow>> {
        let ids: Vec<MessageRow> = {
            let c = self.c();
            let mut st = c
                .prepare(
                    "SELECT id,addr,name,subject,received,snippet,status,read,words FROM messages
                     WHERE (CASE WHEN ?1 IN ('getaggt','ungetaggt') THEN status='stapel' ELSE status=?1 END)
                       AND (?1 != 'getaggt' OR id IN (SELECT msg_id FROM tags))
                       AND (?1 != 'ungetaggt' OR id NOT IN (SELECT msg_id FROM tags))
                       AND (?2 IS NULL OR id IN (SELECT msg_id FROM tags WHERE tag=?2))
                     ORDER BY received DESC LIMIT 500",
                )
                .map_err(err)?;
            let rows = st.query_map(params![status, tag], row_to_message).map_err(err)?;
            rows.collect::<std::result::Result<_, _>>().map_err(err)?
        };
        ids.into_iter().map(|m| self.with_tags(m)).collect()
    }

    fn with_tags(&self, mut m: MessageRow) -> Result<MessageRow> {
        let c = self.c();
        let mut st = c.prepare("SELECT tag FROM tags WHERE msg_id=?1 ORDER BY tag").map_err(err)?;
        m.tags = st
            .query_map([&m.id], |r| r.get::<_, String>(0))
            .map_err(err)?
            .collect::<std::result::Result<_, _>>()
            .map_err(err)?;
        Ok(m)
    }

    pub fn get(&self, id: &str) -> Result<Option<MessageFull>> {
        let found = {
            let c = self.c();
            c.query_row(
                "SELECT id,addr,name,subject,received,snippet,status,read,words,COALESCE(html,'') FROM messages WHERE id=?1",
                [id],
                |r| Ok((row_to_message(r)?, r.get::<_, String>(9)?)),
            )
            .optional()
            .map_err(err)?
        };
        match found {
            None => Ok(None),
            Some((row, html)) => Ok(Some(MessageFull { has_body: !html.is_empty(), html, row: self.with_tags(row)? })),
        }
    }

    pub fn mark_read(&self, id: &str, read: bool) -> Result<()> {
        self.c()
            .execute("UPDATE messages SET read=?2 WHERE id=?1", params![id, read as i64])
            .map_err(err)?;
        Ok(())
    }

    pub fn counts(&self) -> Result<Vec<(String, i64, i64)>> {
        let c = self.c();
        let mut st = c
            .prepare("SELECT status, COUNT(*), SUM(CASE WHEN read=0 THEN 1 ELSE 0 END) FROM messages GROUP BY status")
            .map_err(err)?;
        let rows = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, Option<i64>>(2)?.unwrap_or(0))))
            .map_err(err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(err)
    }

    // --- Tags -------------------------------------------------------------------

    pub fn add_tag(&self, msg_id: &str, tag: &str) -> Result<()> {
        self.c()
            .execute("INSERT OR IGNORE INTO tags(msg_id,tag) VALUES(?1,?2)", params![msg_id, tag.trim()])
            .map_err(err)?;
        Ok(())
    }

    pub fn remove_tag(&self, msg_id: &str, tag: &str) -> Result<()> {
        self.c()
            .execute("DELETE FROM tags WHERE msg_id=?1 AND tag=?2", params![msg_id, tag])
            .map_err(err)?;
        Ok(())
    }

    /// Tag automatisch für alle Mails dieses Absenders (jetzt und künftig).
    pub fn tag_sender(&self, addr: &str, tag: &str) -> Result<()> {
        let tag = tag.trim();
        let c = self.c();
        c.execute("INSERT OR IGNORE INTO sender_tags(addr,tag) VALUES(?1,?2)", params![addr, tag])
            .map_err(err)?;
        c.execute(
            "INSERT OR IGNORE INTO tags(msg_id,tag) SELECT id, ?2 FROM messages WHERE addr=?1",
            params![addr, tag],
        )
        .map_err(err)?;
        Ok(())
    }

    pub fn all_tags(&self) -> Result<Vec<(String, i64)>> {
        let c = self.c();
        let mut st = c
            .prepare(
                "SELECT t.tag, COUNT(*) FROM tags t JOIN messages m ON m.id=t.msg_id
                 WHERE m.status='stapel' GROUP BY t.tag ORDER BY COUNT(*) DESC",
            )
            .map_err(err)?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(err)
    }


    /// (getaggt, ungetaggt) im Lesestapel, jeweils (gesamt, ungelesen).
    pub fn tag_counts(&self) -> Result<[(i64, i64); 2]> {
        let c = self.c();
        let q = |not: &str| -> Result<(i64, i64)> {
            c.query_row(
                &format!(
                    "SELECT COUNT(*), COALESCE(SUM(CASE WHEN read=0 THEN 1 ELSE 0 END),0) FROM messages
                     WHERE status='stapel' AND id {not} IN (SELECT msg_id FROM tags)"
                ),
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(err)
        };
        Ok([q("")?, q("NOT")?])
    }

    /// Für die Rückfrage „alle Mails dieses Absenders?“: (alle Mails, Mails ohne diesen Tag, Absender hat den Tag schon als Standard).
    pub fn sender_tag_info(&self, addr: &str, tag: &str) -> Result<(i64, i64, bool)> {
        let c = self.c();
        let total: i64 = c.query_row("SELECT COUNT(*) FROM messages WHERE addr=?1", [addr], |r| r.get(0)).map_err(err)?;
        let without: i64 = c
            .query_row(
                "SELECT COUNT(*) FROM messages WHERE addr=?1 AND id NOT IN (SELECT msg_id FROM tags WHERE tag=?2)",
                params![addr, tag],
                |r| r.get(0),
            )
            .map_err(err)?;
        let rule: bool = c
            .query_row("SELECT COUNT(*) FROM sender_tags WHERE addr=?1 AND tag=?2", params![addr, tag], |r| r.get::<_, i64>(0))
            .map_err(err)?
            > 0;
        Ok((total, without, rule))
    }

    /// Tags, die dieser Absender sonst schon hat (für Vorschläge).
    pub fn sender_tags_of(&self, addr: &str) -> Result<Vec<String>> {
        let c = self.c();
        let mut st = c
            .prepare("SELECT t.tag FROM tags t JOIN messages m ON m.id=t.msg_id WHERE m.addr=?1 GROUP BY t.tag ORDER BY COUNT(*) DESC")
            .map_err(err)?;
        let rows = st.query_map([addr], |r| r.get::<_, String>(0)).map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    /// Neueste gespeicherte Abmelde-Header dieses Absenders: (List-Unsubscribe, List-Unsubscribe-Post).
    pub fn unsub_headers(&self, addr: &str) -> Option<(String, String)> {
        self.c()
            .query_row(
                "SELECT unsub, COALESCE(unsub_post,'') FROM messages WHERE addr=?1 AND unsub IS NOT NULL AND unsub!=''
                 ORDER BY received DESC LIMIT 1",
                [addr],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten()
    }

    /// Alle Mails eines Absenders (jeder Status), neueste zuerst: (id, Betreff, Datum, gelesen, Status).
    pub fn sender_messages(&self, addr: &str) -> Result<Vec<(String, String, i64, bool, String)>> {
        let c = self.c();
        let mut st = c
            .prepare("SELECT id, COALESCE(subject,''), COALESCE(received,0), COALESCE(read,0), status FROM messages WHERE addr=?1 ORDER BY received DESC LIMIT 300")
            .map_err(err)?;
        let rows = st
            .query_map([addr], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, i64>(3)? != 0, r.get(4)?)))
            .map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    pub fn latest_id(&self, addr: &str) -> Option<String> {
        self.c()
            .query_row("SELECT id FROM messages WHERE addr=?1 ORDER BY received DESC LIMIT 1", [addr], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    pub fn set_unsub(&self, id: &str, unsub: &str, post: &str) -> Result<()> {
        self.c()
            .execute("UPDATE messages SET unsub=?2, unsub_post=?3 WHERE id=?1", params![id, unsub, post])
            .map_err(err)?;
        Ok(())
    }

    pub fn mark_unsubscribed(&self, addr: &str, how: &str) -> Result<()> {
        self.c()
            .execute(
                "INSERT INTO unsubscribed(addr,at,how) VALUES(?1,?2,?3) ON CONFLICT(addr) DO UPDATE SET at=?2, how=?3",
                params![addr, Utc::now().timestamp(), how],
            )
            .map_err(err)?;
        Ok(())
    }

    pub fn unsubscribed(&self) -> Result<Vec<String>> {
        let c = self.c();
        let mut st = c.prepare("SELECT addr FROM unsubscribed").map_err(err)?;
        let rows = st.query_map([], |r| r.get::<_, String>(0)).map_err(err)?;
        rows.collect::<std::result::Result<_, _>>().map_err(err)
    }

    // --- Markierungen -----------------------------------------------------------

    pub fn add_highlight(&self, msg_id: &str, text: &str, color: &str) -> Result<i64> {
        let c = self.c();
        c.execute(
            "INSERT INTO highlights(msg_id,text,color,created) VALUES(?1,?2,?3,?4)",
            params![msg_id, text, color, Utc::now().timestamp()],
        )
        .map_err(err)?;
        Ok(c.last_insert_rowid())
    }

    pub fn highlights(&self, msg_id: &str) -> Result<Vec<Highlight>> {
        let c = self.c();
        let mut st = c
            .prepare("SELECT id,msg_id,text,color,created FROM highlights WHERE msg_id=?1 ORDER BY id")
            .map_err(err)?;
        let rows = st.query_map([msg_id], row_to_highlight).map_err(err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(err)
    }

    pub fn all_highlights(&self) -> Result<Vec<(Highlight, String)>> {
        let c = self.c();
        let mut st = c
            .prepare(
                "SELECT h.id,h.msg_id,h.text,h.color,h.created, m.subject FROM highlights h
                 LEFT JOIN messages m ON m.id=h.msg_id ORDER BY h.id DESC",
            )
            .map_err(err)?;
        let rows = st
            .query_map([], |r| Ok((row_to_highlight(r)?, r.get::<_, Option<String>>(5)?.unwrap_or_default())))
            .map_err(err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(err)
    }

    pub fn delete_highlight(&self, id: i64) -> Result<()> {
        self.c().execute("DELETE FROM highlights WHERE id=?1", [id]).map_err(err)?;
        Ok(())
    }

    // --- Auswertung -------------------------------------------------------------

    /// Ein Eintrag pro Absender: Merkmale der Erkennung plus deine eigene Entscheidung.
    /// Enthält Adressen und Betreffzeilen, aber keine Mail-Texte.
    pub fn export_features(&self) -> Result<Value> {
        let c = self.c();

        // Deine Entscheidungen: genaue Adresse vor Domain-Regel.
        let mut decided: HashMap<String, String> = HashMap::new();
        let mut domain_rule: HashMap<String, String> = HashMap::new();
        {
            let mut st = c.prepare("SELECT addr, rule, learned FROM senders").map_err(err)?;
            let rows = st
                .query_map([], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<i64>>(2)?))
                })
                .map_err(err)?;
            for row in rows {
                let (addr, rule, learned) = row.map_err(err)?;
                let label = match (rule.as_deref(), learned) {
                    (Some("allow"), _) => Some("ja"),
                    (Some("block"), _) => Some("nein"),
                    (_, Some(1)) => Some("ja"),
                    (_, Some(_)) => Some("nein"),
                    _ => None,
                };
                if let Some(l) = label {
                    if addr.starts_with('@') {
                        domain_rule.insert(addr, l.to_string());
                    } else {
                        decided.insert(addr, l.to_string());
                    }
                }
            }
        }
        let mut dates: HashMap<String, Vec<i64>> = HashMap::new();
        {
            let mut st = c.prepare("SELECT addr, received FROM history ORDER BY received").map_err(err)?;
            let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))).map_err(err)?;
            for row in rows {
                let (a, t) = row.map_err(err)?;
                dates.entry(a).or_default().push(t);
            }
        }

        struct Entry {
            name: String,
            status: String,
            n: usize,
            subjects: Vec<String>,
            feat: Option<Value>,
            feat_has_stats: bool,
        }
        let mut by: BTreeMap<String, Entry> = BTreeMap::new();
        let mut st = c
            .prepare("SELECT addr,name,subject,status,feat FROM messages ORDER BY received DESC")
            .map_err(err)?;
        let rows = st
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                ))
            })
            .map_err(err)?;
        for row in rows {
            let (addr, name, subject, status, feat) = row.map_err(err)?;
            let feat: Option<Value> = feat.and_then(|f| serde_json::from_str(&f).ok());
            let has_stats = feat.as_ref().is_some_and(|f| !f["stats"].is_null());
            let e = by.entry(addr).or_insert(Entry { name, status, n: 0, subjects: vec![], feat: None, feat_has_stats: false });
            e.n += 1;
            if e.subjects.len() < 5 && !e.subjects.contains(&subject) {
                e.subjects.push(subject);
            }
            // Bevorzugt die jüngste Mail, für die auch Text-Kennzahlen vorliegen.
            if feat.is_some() && (e.feat.is_none() || (has_stats && !e.feat_has_stats)) {
                e.feat = feat;
                e.feat_has_stats = has_stats;
            }
        }
        let out: Vec<Value> = by
            .into_iter()
            .map(|(addr, e)| {
                let domain = addr.rsplit_once('@').map(|(_, d)| format!("@{d}")).unwrap_or_default();
                let label = decided.get(&addr).or_else(|| domain_rule.get(&domain)).cloned();
                json!({
                    "addr": addr, "name": e.name, "status": e.status, "label": label,
                    "mails": e.n, "subjects": e.subjects, "feat": e.feat,
                    "dates": dates.get(&addr).cloned().unwrap_or_default(),
                })
            })
            .collect();
        Ok(Value::Array(out))
    }
}

fn row_to_highlight(r: &rusqlite::Row) -> rusqlite::Result<Highlight> {
    Ok(Highlight { id: r.get(0)?, msg_id: r.get(1)?, text: r.get(2)?, color: r.get(3)?, created: r.get(4)? })
}

fn row_to_message(r: &rusqlite::Row) -> rusqlite::Result<MessageRow> {
    Ok(MessageRow {
        id: r.get(0)?,
        addr: r.get(1)?,
        name: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
        subject: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
        received: r.get::<_, Option<i64>>(4)?.unwrap_or(0),
        snippet: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
        status: r.get(6)?,
        read: r.get::<_, Option<i64>>(7)?.unwrap_or(0) != 0,
        words: r.get::<_, Option<i64>>(8)?.unwrap_or(0),
        tags: vec![],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg<'a>(id: &'a str, addr: &'a str, status: &'a str) -> NewMessage<'a> {
        NewMessage { id, addr, name: "N", subject: "S", received: 100, snippet: "", status, feat: "{}", unsub: "", unsub_post: "" }
    }

    #[test]
    fn regel_ordnet_bestehende_mails_um() {
        let s = Store::in_memory().unwrap();
        s.insert_message(&msg("1", "a@blaze.eu", "zu_pruefen")).unwrap();
        s.insert_message(&msg("2", "b@blaze.eu", "ignorieren")).unwrap();
        s.set_rule("@blaze.eu", "allow").unwrap();
        assert_eq!(s.list("stapel", None).unwrap().len(), 2);
        assert!(s.memory().unwrap().allow.contains("@blaze.eu"));
        s.set_rule("a@blaze.eu", "block").unwrap();
        assert_eq!(s.list("ignorieren", None).unwrap().len(), 1);
        assert!(s.set_rule("keine-adresse", "allow").is_err());
    }

    #[test]
    fn tags_und_highlights() {
        let s = Store::in_memory().unwrap();
        s.insert_message(&msg("1", "a@x.de", "stapel")).unwrap();
        s.tag_sender("a@x.de", "Design").unwrap();
        s.insert_message(&msg("2", "a@x.de", "stapel")).unwrap(); // erbt Tag
        assert_eq!(s.list("stapel", Some("Design")).unwrap().len(), 2);
        s.add_tag("1", "Lange Lektüre").unwrap();
        s.remove_tag("1", "Design").unwrap();
        assert_eq!(s.list("stapel", Some("Design")).unwrap().len(), 1);
        let h = s.add_highlight("1", "ein Satz", "yellow").unwrap();
        assert_eq!(s.highlights("1").unwrap().len(), 1);
        s.delete_highlight(h).unwrap();
        assert!(s.highlights("1").unwrap().is_empty());
    }

    #[test]
    fn gelernt_und_verlauf() {
        let s = Store::in_memory().unwrap();
        s.insert_message(&msg("1", "a@x.de", "zu_pruefen")).unwrap();
        s.set_learned("a@x.de", true).unwrap();
        s.add_history("a@x.de", 1000).unwrap();
        let mem = s.memory().unwrap();
        assert_eq!(mem.learned.get("a@x.de"), Some(&true));
        assert_eq!(mem.history["a@x.de"].len(), 1);
        assert_eq!(s.list("stapel", None).unwrap().len(), 1);
    }

    #[test]
    fn entscheidung_ersetzt_regel_derselben_adresse() {
        let s = Store::in_memory().unwrap();
        s.insert_message(&msg("1", "a@x.de", "stapel")).unwrap();
        s.set_rule("a@x.de", "block").unwrap();
        s.set_learned("a@x.de", true).unwrap(); // „doch Newsletter“
        let mem = s.memory().unwrap();
        assert!(mem.block.is_empty());
        assert_eq!(crate::scanner::by_rules("a@x.de", &mem), Some(crate::scanner::Verdict::Stapel));
        assert_eq!(s.list("stapel", None).unwrap().len(), 1);
    }

    #[test]
    fn neu_einordnen_behaelt_lesestatus_und_text() {
        let s = Store::in_memory().unwrap();
        s.insert_message(&msg("1", "a@x.de", "stapel")).unwrap();
        s.set_body("1", "<p>Text</p>", "Text", 1).unwrap();
        s.mark_read("1", true).unwrap();
        s.insert_message(&NewMessage { status: "ignorieren", feat: "{\"hs\":1}", ..msg("1", "a@x.de", "x") }).unwrap();
        let m = s.get("1").unwrap().unwrap();
        assert_eq!(m.row.status, "ignorieren");
        assert!(m.row.read && m.has_body);
    }

    #[test]
    fn export_enthaelt_entscheidung_und_merkmale() {
        let s = Store::in_memory().unwrap();
        let f = r#"{"hs":6,"stats":{"words":10,"links":1,"promo":0}}"#;
        s.insert_message(&NewMessage { feat: f, ..msg("1", "a@x.de", "stapel") }).unwrap();
        s.insert_message(&msg("2", "b@x.de", "zu_pruefen")).unwrap();
        s.set_learned("b@x.de", false).unwrap();
        let v = s.export_features().unwrap();
        let a = &v.as_array().unwrap()[0];
        assert_eq!(a["addr"], "a@x.de");
        assert_eq!(a["feat"]["hs"], 6);
        assert!(a["label"].is_null());
        assert_eq!(v[1]["label"], "nein");
    }
}
