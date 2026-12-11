//! Newsletter-Erkennung
//!
//! Reihenfolge:
//!   1. Manuelle Regeln und gelernte Entscheidungen   -> gewinnen immer
//!   2. Punkte aus den Headern und dem Betreff        -> nur bei sehr klarem Bild entscheidend
//!   3. Sonst: Punkte aus dem Inhalt einer Mail       -> ja / nein / "zu prüfen"
//!
//! Entschieden wird pro ABSENDER, nicht pro Mail.

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

// Schwellen: hier drehen, wenn zu viel oder zu wenig durchkommt
pub const HEADER_SURE_YES: i32 = 9; // ab hier reicht der Header, Text wird nie geladen
pub const HEADER_SURE_NO: i32 = 0; // bis hier (und kein Abmelde-Link) = persönliche Mail
pub const TOTAL_YES: i32 = 7;
pub const TOTAL_NO: i32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verdict {
    Stapel,
    Ignorieren,
    ZuPruefen,
}

impl Verdict {
    pub fn as_str(&self) -> &'static str {
        match self {
            Verdict::Stapel => "stapel",
            Verdict::Ignorieren => "ignorieren",
            Verdict::ZuPruefen => "zu_pruefen",
        }
    }
}

/// Kennzahlen des Mailtexts (der Text selbst wird nicht gespeichert).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TextStats {
    pub words: usize,
    pub links: usize,
    pub promo: usize,
}

impl TextStats {
    pub fn from_text(text: &str, links: usize) -> Self {
        TextStats { words: text.split_whitespace().count(), links, promo: PROMO.find_iter(text).count() }
    }
}

#[derive(Clone, Debug)]
pub struct Mail {
    pub id: String,
    pub sender: String, // "news@atlasderdinge.de" (klein geschrieben)
    pub name: String,
    pub subject: String,
    pub headers: HashMap<String, String>, // Header-Namen klein geschrieben
    pub labels: Vec<String>,              // Gmail-Labels, z. B. CATEGORY_PROMOTIONS
    pub received: DateTime<Utc>,
    pub stats: Option<TextStats>, // erst bei Bedarf bekannt
}

#[derive(Clone, Debug, Default)]
pub struct SenderMemory {
    pub allow: HashSet<String>, // Adressen oder "@domain.de"
    pub block: HashSet<String>,
    pub learned: HashMap<String, bool>,
    pub history: HashMap<String, Vec<DateTime<Utc>>>,
}

/// Echte Newsletter-Plattformen. Allgemeine Versanddienste (Mailchimp & Co.)
/// zählen nicht: darüber verschicken auch Shops ihre Werbung.
const PLATFORMS: [&str; 6] = [
    "substack.com",
    "beehiiv.com",
    "buttondown.email",
    "ghost.io",
    "convertkit.com",
    "kit.com",
];

/// Systemmails, Benachrichtigungen, Willkommens- und Bestellmails.
static TRANSACTIONAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(rechnung|bestellung|bestätig|passwort|password|\bcode\b|login|anmeldung|versand|lieferung|termin|receipt|invoice|\border\b|verify|verifizier|sendung|zustellung|paket|\bagb\b|opt-in|zahlung|abonnement.*(verlänger|läuft)|welcome to|willkommen (bei|in|im)|thanks for|thank you for|danke für|your order|shipped|tracking|made updates|commented|mentioned you|invited you|einladung|security alert|sicherheits(warnung|hinweis)|new login|neue anmeldung|sign-in|zurücksetzen|\breset\b|your account|dein konto|ihr konto|datenschutz|privacy policy|nutzungsbedingungen|terms of)",
    )
    .unwrap()
});

/// Werbung im Betreff.
static SUBJECT_PROMO: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(\d\s?%|[$€£]\s?\d|\d\s?[€$£]|rabatt|\bsale\b|gutschein|\bangebot|\bdeals?\b|black friday|cyber monday|stocking stuffers|% off|\boff\b.*\bcode\b|free shipping|versandkostenfrei|nur heute|last chance|letzte chance|jetzt kaufen|shop now|jetzt sparen|\bsparen\b|gift guide|geschenktipps|wish ?list)",
    )
    .unwrap()
});

static PROMO: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(\d+\s?%|rabatt|\bsale\b|gutschein|nur heute|angebot|€)").unwrap()
});
static ISSUE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(ausgabe|issue|nr\.|#)\s?\d+").unwrap());

pub fn matches(sender: &str, entries: &HashSet<String>) -> bool {
    let domain = match sender.rsplit_once('@') {
        Some((_, d)) => format!("@{d}"),
        None => String::new(),
    };
    entries.contains(sender) || (!domain.is_empty() && entries.contains(&domain))
}

pub fn header_score(mail: &Mail, mem: &SenderMemory) -> i32 {
    let h = &mail.headers;
    let mut s = 0;
    if h.contains_key("list-unsubscribe") {
        s += 3; // Abmelde-Link (RFC 2369)
    }
    if h.contains_key("list-unsubscribe-post") {
        s += 1; // One-Click (RFC 8058)
    }
    if h.contains_key("list-id") {
        s += 2; // Mailingliste (RFC 2919)
    }
    if let Some(p) = h.get("precedence") {
        let p = p.to_lowercase();
        if p == "bulk" || p == "list" {
            s += 1;
        }
    }
    let list_id = h.get("list-id").map(String::as_str).unwrap_or("");
    if PLATFORMS.iter().any(|p| mail.sender.contains(p) || list_id.contains(p)) {
        s += 3;
    }
    if ISSUE.is_match(&mail.subject) {
        s += 2;
    }
    if mem.history.get(&mail.sender).is_some_and(|d| regular_rhythm(d)) {
        s += 2;
    }
    // Googles eigene Einschätzung: nur schwach gewichtet, denn auch echte
    // Newsletter landen oft unter "Werbung".
    if mail.labels.iter().any(|l| l == "CATEGORY_PROMOTIONS") {
        s -= 2;
    }
    if mail.labels.iter().any(|l| l == "CATEGORY_SOCIAL") {
        s -= 3;
    }
    if SUBJECT_PROMO.is_match(&mail.subject) {
        s -= 4;
    }
    if TRANSACTIONAL.is_match(&mail.subject) {
        s -= 6;
    }
    s
}

pub fn content_score(mail: &Mail) -> i32 {
    let Some(st) = mail.stats else { return 0 };
    let mut s = 0;
    if st.words > 400 {
        s += 2;
    }
    if st.words > 0 && (st.links as f64 / st.words as f64) < 0.03 {
        s += 1;
    }
    // Werbung = viele Preis-/Rabatt-Wörter im VERHÄLTNIS zur Textlänge
    if st.words > 0 && st.promo as f64 / st.words as f64 * 1000.0 > 8.0 {
        s -= 3;
    }
    // Katalog-Mail: kaum Text, viele Links
    if st.words < 150 && st.links >= 6 {
        s -= 2;
    }
    s
}

/// Kommt der Absender in festen Abständen (täglich, wöchentlich …)?
pub fn regular_rhythm(dates: &[DateTime<Utc>]) -> bool {
    if dates.len() < 3 {
        return false;
    }
    let mut d = dates.to_vec();
    d.sort();
    let gaps: Vec<i64> = d.windows(2).map(|w| (w[1] - w[0]).num_days()).collect();
    let (min, max) = (gaps.iter().min().unwrap(), gaps.iter().max().unwrap());
    max - min <= 2
}

fn verdict_of(yes: bool) -> Verdict {
    if yes {
        Verdict::Stapel
    } else {
        Verdict::Ignorieren
    }
}

/// Stufe 1. Eine Entscheidung für genau diese Adresse schlägt eine Domain-Regel;
/// innerhalb einer Ebene gewinnt "ignorieren".
pub fn by_rules(sender: &str, mem: &SenderMemory) -> Option<Verdict> {
    if mem.block.contains(sender) {
        return Some(Verdict::Ignorieren);
    }
    if mem.allow.contains(sender) {
        return Some(Verdict::Stapel);
    }
    if let Some(&yes) = mem.learned.get(sender) {
        return Some(verdict_of(yes));
    }
    let domain = sender.rsplit_once('@').map(|(_, d)| format!("@{d}"))?;
    if mem.block.contains(&domain) {
        return Some(Verdict::Ignorieren);
    }
    if mem.allow.contains(&domain) {
        return Some(Verdict::Stapel);
    }
    None
}

/// Stufe 2. Some(..), wenn eindeutig – sonst None (= Text laden).
pub fn by_headers(mail: &Mail, mem: &SenderMemory) -> Option<Verdict> {
    let hs = header_score(mail, mem);
    if hs >= HEADER_SURE_YES {
        return Some(Verdict::Stapel);
    }
    if hs < HEADER_SURE_NO {
        return Some(Verdict::Ignorieren); // z. B. Bestellung, Willkommensmail, Werbe-Betreff
    }
    if hs == HEADER_SURE_NO && !mail.headers.contains_key("list-unsubscribe") {
        return Some(Verdict::Ignorieren); // persönliche Mail – Text nie laden
    }
    None
}

/// Stufe 3. Erst aufrufen, nachdem `mail.stats` gesetzt wurde.
pub fn by_content(mail: &Mail, mem: &SenderMemory) -> Verdict {
    let total = header_score(mail, mem) + content_score(mail);
    if total >= TOTAL_YES {
        Verdict::Stapel
    } else if total <= TOTAL_NO {
        Verdict::Ignorieren
    } else {
        Verdict::ZuPruefen
    }
}

/// Alles auf einmal – für Tests und die Auswertung.
pub fn classify(mail: &Mail, mem: &SenderMemory) -> Verdict {
    by_rules(&mail.sender, mem)
        .or_else(|| by_headers(mail, mem))
        .unwrap_or_else(|| by_content(mail, mem))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(sender: &str, subject: &str, hdr: &[(&str, &str)], words: usize, links: usize, promo: usize) -> Mail {
        Mail {
            id: "x".into(),
            sender: sender.into(),
            name: sender.into(),
            subject: subject.into(),
            headers: hdr.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            labels: vec![],
            received: Utc::now(),
            stats: Some(TextStats { words, links, promo }),
        }
    }

    const LU: [(&str, &str); 2] = [("list-unsubscribe", "x"), ("list-unsubscribe-post", "x")];

    fn with(extra: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static str)> {
        let mut v = LU.to_vec();
        v.extend_from_slice(extra);
        v
    }

    /// Zwölf echte Mails (nur Kennzahlen) aus der ersten Stichprobe.
    #[test]
    fn erste_stichprobe() {
        let mem = SenderMemory::default();
        let cases: Vec<(Mail, Verdict)> = vec![
            (mk("info@mail.bahncard.bahn.de", "Ihre BahnCard Vorteile", &with(&[("list-id", "<b>")]), 249, 12, 0), Verdict::ZuPruefen),
            (mk("newsletter@slanted.de", "Slanted Nr. 12", &with(&[("list-id", "<s>"), ("precedence", "bulk")]), 758, 44, 0), Verdict::Stapel),
            (mk("announcements@kitbash.com", "Neue Kits", &LU, 241, 10, 3), Verdict::Ignorieren),
            (mk("discover@cosmos.so", "Discover", &with(&[("list-id", "<c>"), ("precedence", "bulk")]), 1425, 27, 0), Verdict::Stapel),
            (mk("mail@jazzherobooks.com", "Neues Buch", &with(&[("list-id", "<x.mailchimp.com>"), ("precedence", "bulk")]), 154, 7, 0), Verdict::Stapel),
            (mk("jobs@mail.xing.com", "Neue Jobs", &with(&[("list-id", "<x>")]), 497, 62, 4), Verdict::ZuPruefen),
            (mk("welcomejpeg@substack.com", "Welcome", &with(&[("list-id", "<w.substack.com>")]), 2214, 39, 0), Verdict::Stapel),
            (mk("musicradar@smartbrief.com", "Daily", &LU, 487, 63, 4), Verdict::ZuPruefen),
            (mk("info@service.otto.de", "Deine Sendung ist da", &[("list-id", "<o>")], 287, 18, 0), Verdict::Ignorieren),
            (mk("social@42network.org", "Galactic Post", &with(&[("list-id", "<g>")]), 2013, 25, 0), Verdict::Stapel),
            (mk("news@blazetype.eu", "Blaze", &LU, 333, 41, 0), Verdict::ZuPruefen),
            (mk("hello@historyfacts.com", "Facts", &LU, 477, 36, 0), Verdict::ZuPruefen),
        ];
        for (mail, expected) in cases {
            assert_eq!(classify(&mail, &mem), expected, "{}", mail.sender);
        }
    }

    /// Fälle aus dem zweiten Test: Angebote und Benachrichtigungen, die fälschlich im Lesestapel lagen.
    #[test]
    fn angebote_und_benachrichtigungen() {
        let mem = SenderMemory::default();
        let shop = [("list-unsubscribe", "x"), ("list-unsubscribe-post", "x"), ("list-id", "<s.mailchimp.com>"), ("precedence", "bulk")];
        // Willkommensmail eines Shops
        let m = mk("hello@fracturesounds.com", "Welcome to Fracture Sounds!", &shop, 120, 12, 1);
        assert_eq!(classify(&m, &mem), Verdict::Ignorieren);
        // Benachrichtigung von Notion
        let m = mk("notify@mail.notion.so", "Ben S made updates in Workspace von Ben S", &shop, 60, 5, 0);
        assert_eq!(classify(&m, &mem), Verdict::Ignorieren);
        // Weihnachts-Angebot mit allen Versand-Headern
        let m = mk("news@uaudio.com", "Stocking Stuffers for Your Studio", &shop, 180, 20, 2);
        assert_ne!(classify(&m, &mem), Verdict::Stapel);
        let m = mk("shop@example.de", "20% Rabatt auf alles", &shop, 90, 14, 0);
        assert_eq!(classify(&m, &mem), Verdict::Ignorieren);
    }

    /// Ein Substack-Newsletter in Googles Rubrik "Werbung" soll trotzdem im Stapel landen.
    #[test]
    fn substack_unter_werbung_bleibt_im_stapel() {
        let mut m = mk("x@substack.com", "Die Kunst des langsamen Lesens", &with(&[("list-id", "<x.substack.com>")]), 2200, 30, 0);
        m.labels = vec!["CATEGORY_PROMOTIONS".into()];
        assert_eq!(classify(&m, &SenderMemory::default()), Verdict::Stapel);
    }

    #[test]
    fn regeln_gewinnen() {
        let mut mem = SenderMemory::default();
        let m = mk("news@blazetype.eu", "Blaze", &LU, 333, 41, 0);
        mem.allow.insert("@blazetype.eu".into());
        assert_eq!(classify(&m, &mem), Verdict::Stapel);
        mem.block.insert("news@blazetype.eu".into());
        assert_eq!(classify(&m, &mem), Verdict::Ignorieren); // genaue Adresse schlägt Domain
        // Domain gesperrt, einzelne Adresse ausdrücklich erlaubt -> Adresse gewinnt
        let mut mem = SenderMemory::default();
        mem.block.insert("@shop.de".into());
        mem.allow.insert("brief@shop.de".into());
        assert_eq!(by_rules("brief@shop.de", &mem), Some(Verdict::Stapel));
        assert_eq!(by_rules("sale@shop.de", &mem), Some(Verdict::Ignorieren));
    }

    #[test]
    fn gelernt_schlaegt_domainregel() {
        let mut mem = SenderMemory::default();
        mem.allow.insert("@blazetype.eu".into());
        mem.learned.insert("spam@blazetype.eu".into(), false);
        assert_eq!(by_rules("spam@blazetype.eu", &mem), Some(Verdict::Ignorieren));
        assert_eq!(by_rules("news@blazetype.eu", &mem), Some(Verdict::Stapel));
    }

    #[test]
    fn persoenliche_mail_laedt_keinen_text() {
        let m = mk("anna@example.de", "Hallo", &[], 50, 0, 0);
        assert_eq!(by_headers(&m, &SenderMemory::default()), Some(Verdict::Ignorieren));
    }

    #[test]
    fn rhythmus() {
        use chrono::Duration;
        let t = Utc::now();
        let weekly: Vec<_> = (0..4).map(|i| t - Duration::days(7 * i)).collect();
        assert!(regular_rhythm(&weekly));
        assert!(!regular_rhythm(&weekly[..2]));
        let wild = vec![t, t - Duration::days(1), t - Duration::days(30)];
        assert!(!regular_rhythm(&wild));
    }
}
