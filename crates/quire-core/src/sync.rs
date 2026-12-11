//! Abgleich: Mails holen, Absender einordnen, Lesestapel füllen.

use crate::gmail::{Gmail, Meta};
use crate::mime;
use crate::scanner::{self, Mail, SenderMemory, TextStats, Verdict};
use crate::store::{NewMessage, Store};
use crate::Result;
use chrono::{TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

#[derive(Serialize, Default, Debug)]
pub struct Report {
    pub neue_mails: usize,
    pub stapel: usize,
    pub ignoriert: usize,
    pub zu_pruefen: usize,
}

/// Merkmale, die zur Einordnung geführt haben. Wird pro Mail gespeichert und
/// für die Auswertung exportiert (kein Mailtext, nur Kennzahlen).
#[derive(Serialize, Deserialize, Default, Debug, Clone)]
pub struct Feat {
    pub lu: bool,
    pub post: bool,
    pub list_id: Option<String>,
    pub precedence: Option<String>,
    pub labels: Vec<String>,
    pub stats: Option<TextStats>,
    pub hs: i32,
    pub cs: i32,
    /// Wodurch entschieden wurde: "rule", "header" oder "content".
    pub by: String,
}

pub fn feat_of(m: &Mail, mem: &SenderMemory, by: &str) -> Feat {
    Feat {
        lu: m.headers.contains_key("list-unsubscribe"),
        post: m.headers.contains_key("list-unsubscribe-post"),
        list_id: m.headers.get("list-id").cloned(),
        precedence: m.headers.get("precedence").cloned(),
        labels: m.labels.clone(),
        stats: m.stats,
        hs: scanner::header_score(m, mem),
        cs: scanner::content_score(m),
        by: by.to_string(),
    }
}

pub type Progress<'a> = &'a (dyn Fn(&str, usize, usize) + Sync);

/// Wie viele Newsletter-Texte pro Abgleich geladen werden (neueste zuerst).
const MAX_BODIES: usize = 80;

pub fn to_mail(meta: &Meta) -> Mail {
    let (name, sender) = mime::parse_from(meta.headers.get("from").map(String::as_str).unwrap_or(""));
    Mail {
        id: meta.id.clone(),
        sender,
        name,
        subject: mime::decode_header(meta.headers.get("subject").map(String::as_str).unwrap_or("")),
        headers: meta.headers.clone(),
        labels: meta.labels.clone(),
        received: Utc.timestamp_opt(meta.internal_date, 0).single().unwrap_or_else(Utc::now),
        stats: None,
    }
}

/// Stufe 1–2 für je einen Vertreter pro Absender.
/// Gibt eindeutige Urteile (mit Grund) zurück und die Absender, bei denen der Text nötig ist.
pub fn stage_one(reps: &[&Mail], mem: &SenderMemory) -> (HashMap<String, (Verdict, &'static str)>, Vec<String>) {
    let mut verdicts = HashMap::new();
    let mut pending = Vec::new();
    for m in reps {
        if let Some(v) = scanner::by_rules(&m.sender, mem) {
            verdicts.insert(m.sender.clone(), (v, "rule"));
        } else if let Some(v) = scanner::by_headers(m, mem) {
            verdicts.insert(m.sender.clone(), (v, "header"));
        } else {
            pending.push(m.sender.clone());
        }
    }
    (verdicts, pending)
}

fn plain_to_html(text: &str) -> String {
    let esc = text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    esc.split("\n\n")
        .map(|p| format!("<p>{}</p>", p.trim().replace('\n', "<br>")))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Text holen, bereinigen und speichern.
pub fn load_body(gmail: &Gmail, store: &Store, id: &str) -> Result<()> {
    let (html, plain) = gmail.body(id)?;
    save_body(store, id, &html, &plain)
}

fn save_body(store: &Store, id: &str, html: &str, plain: &str) -> Result<()> {
    let text = if !html.is_empty() { mime::html_to_text(html) } else { plain.to_string() };
    let shown = if !html.is_empty() { mime::sanitize(html) } else { plain_to_html(plain) };
    store.set_body(id, &shown, &text, mime::word_count(&text))
}

/// `force`: alle Mails im Zeitraum neu einordnen (z. B. nach einer Verbesserung der Erkennung).
/// Entscheidungen von Hand, Tags, Markierungen und Gelesen-Status bleiben erhalten.
pub fn sync(store: &Store, days: u32, limit: usize, force: bool, progress: Progress) -> Result<Report> {
    let gmail = Gmail::connect(store)?;

    progress("Postfach wird durchsucht …", 0, 0);
    let known = store.known_ids()?;
    let ids: Vec<String> = gmail
        .list_ids(days, limit)?
        .into_iter()
        .filter(|i| force || !known.contains(i))
        .collect();
    let mut report = Report { neue_mails: ids.len(), ..Default::default() };
    if ids.is_empty() {
        return Ok(report);
    }

    // 1) nur Köpfe laden
    progress("Absender werden gelesen …", 0, ids.len());
    let metas: Vec<Meta> = gmail.parallel(&ids, |g, id| g.metadata(id)).into_iter().filter_map(|(_, r)| r.ok()).collect();
    let mut mails: Vec<Mail> = metas.iter().map(to_mail).collect();
    let snippets: HashMap<String, String> = metas.iter().map(|m| (m.id.clone(), m.snippet.clone())).collect();
    for m in &mails {
        store.add_history(&m.sender, m.received.timestamp())?;
    }
    let mem = store.memory()?;

    // 2) pro Absender die neueste Mail als Vertreter
    let mut by_sender: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, m) in mails.iter().enumerate() {
        by_sender.entry(m.sender.clone()).or_default().push(i);
    }
    let rep_idx: HashMap<String, usize> = by_sender
        .iter()
        .map(|(s, idx)| (s.clone(), *idx.iter().max_by_key(|&&i| mails[i].received).unwrap()))
        .collect();
    let reps: Vec<&Mail> = rep_idx.values().map(|&i| &mails[i]).collect();
    let (mut verdicts, pending) = stage_one(&reps, &mem);

    // 3) nur bei unklaren Absendern: eine Mail im Text ansehen
    let pending_ids: Vec<String> = pending.iter().map(|s| mails[rep_idx[s]].id.clone()).collect();
    progress("Unklare Absender werden geprüft …", 0, pending_ids.len());
    for (id, res) in gmail.parallel(&pending_ids, |g, id| g.body(id)) {
        let Ok((html, plain)) = res else { continue };
        let Some(i) = mails.iter().position(|m| m.id == id) else { continue };
        let text = if !html.is_empty() { mime::html_to_text(&html) } else { plain };
        mails[i].stats = Some(TextStats::from_text(&text, mime::count_links(&html)));
    }
    for s in &pending {
        let i = rep_idx[s];
        verdicts.insert(s.clone(), (scanner::by_content(&mails[i], &mem), "content"));
    }

    // 4) speichern
    for m in &mails {
        let (v, by) = verdicts.get(&m.sender).copied().unwrap_or((Verdict::ZuPruefen, "none"));
        let feat = serde_json::to_string(&feat_of(m, &mem, by)).unwrap_or_default();
        store.insert_message(&NewMessage {
            id: &m.id,
            addr: &m.sender,
            name: &m.name,
            subject: &m.subject,
            received: m.received.timestamp(),
            snippet: snippets.get(&m.id).map(String::as_str).unwrap_or(""),
            status: v.as_str(),
            feat: &feat,
            unsub: m.headers.get("list-unsubscribe").map(String::as_str).unwrap_or(""),
            unsub_post: m.headers.get("list-unsubscribe-post").map(String::as_str).unwrap_or(""),
        })?;
        match v {
            Verdict::Stapel => report.stapel += 1,
            Verdict::Ignorieren => report.ignoriert += 1,
            Verdict::ZuPruefen => report.zu_pruefen += 1,
        }
    }

    // 5) Texte für den Lesestapel laden (zum Offline-Lesen), soweit noch nicht vorhanden
    let mut want: Vec<&Mail> = mails
        .iter()
        .filter(|m| verdicts.get(&m.sender).map(|v| v.0) == Some(Verdict::Stapel) && !store.has_body(&m.id))
        .collect();
    want.sort_by_key(|m| std::cmp::Reverse(m.received));
    let want_ids: Vec<String> = want.iter().take(MAX_BODIES).map(|m| m.id.clone()).collect();
    progress("Lesestapel wird geladen …", 0, want_ids.len());
    for (id, res) in gmail.parallel(&want_ids, |g, id| g.body(id)) {
        if let Ok((html, plain)) = res {
            save_body(store, &id, &html, &plain)?;
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mail(sender: &str, subject: &str, hdr: &[(&str, &str)]) -> Mail {
        Mail {
            id: sender.into(),
            sender: sender.into(),
            name: sender.into(),
            subject: subject.into(),
            headers: hdr.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            labels: vec![],
            received: Utc::now(),
            stats: None,
        }
    }

    #[test]
    fn stufe_eins_sortiert_und_merkt_unklare() {
        let sicher = mail("a@sub.substack.com", "Hallo", &[("list-unsubscribe", "x"), ("list-unsubscribe-post", "x"), ("list-id", "<a.substack.com>")]);
        let privat = mail("anna@web.de", "Hallo", &[]);
        let unklar = mail("x@news.de", "Hallo", &[("list-unsubscribe", "x")]);
        let angebot = mail("shop@shop.de", "20% Rabatt", &[("list-unsubscribe", "x"), ("list-id", "<s>")]);
        let (v, pending) = stage_one(&[&sicher, &privat, &unklar, &angebot], &SenderMemory::default());
        assert_eq!(v["a@sub.substack.com"], (Verdict::Stapel, "header"));
        assert_eq!(v["anna@web.de"], (Verdict::Ignorieren, "header"));
        // Werbe-Betreff mit Abmelde-Link: nicht sicher genug – der Text entscheidet
        assert!(!v.contains_key("shop@shop.de"));
        assert_eq!(pending, vec!["x@news.de".to_string(), "shop@shop.de".to_string()]);
    }

    #[test]
    fn merkmale_werden_ausgelesen() {
        let mut m = mail("a@b.de", "Hallo", &[("list-unsubscribe", "x"), ("list-id", "<l>"), ("precedence", "bulk")]);
        m.stats = Some(TextStats { words: 500, links: 4, promo: 0 });
        let f = feat_of(&m, &SenderMemory::default(), "content");
        assert!(f.lu && !f.post);
        assert_eq!(f.list_id.as_deref(), Some("<l>"));
        assert_eq!((f.hs, f.cs), (6, 3));
    }

    #[test]
    fn klartext_wird_html() {
        assert_eq!(plain_to_html("a < b\n\nzwei"), "<p>a &lt; b</p>\n<p>zwei</p>");
    }
}
