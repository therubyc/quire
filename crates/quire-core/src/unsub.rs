//! Newsletter abbestellen über die Abmelde-Header der Mails (RFC 2369 / RFC 8058).
//!
//! Quire darf nur lesen und nichts senden. Deshalb gilt:
//! - „One-Click“ (https + List-Unsubscribe-Post): Quire stellt die Anfrage selbst.
//! - nur eine https-Seite: wird im Browser geöffnet, dort bestätigst du.
//! - nur mailto: wird im Mailprogramm geöffnet, dort sendest du.

use crate::{err, Result};
use std::time::Duration;

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Automatisch abbestellt.
    Done,
    /// Seite muss im Browser bestätigt werden.
    Browser(String),
    /// Abmelde-Mail muss im Mailprogramm gesendet werden.
    Mailto(String),
    /// Keine Abmelde-Information vorhanden.
    None,
}

/// Zerlegt `<https://…>, <mailto:…>` in (https-Link, mailto-Link).
pub fn parse(header: &str) -> (Option<String>, Option<String>) {
    let mut https = None;
    let mut mailto = None;
    for part in header.split('<').skip(1) {
        let Some(end) = part.find('>') else { continue };
        let v = part[..end].trim();
        if v.starts_with("https://") && https.is_none() {
            https = Some(v.to_string());
        } else if v.starts_with("mailto:") && mailto.is_none() {
            mailto = Some(v.to_string());
        }
    }
    (https, mailto)
}

fn one_click(post_header: &str) -> bool {
    post_header.to_ascii_lowercase().contains("list-unsubscribe=one-click")
}

/// Nur öffentliche https-Adressen mit Namen; keine lokalen Adressen oder IP-Nummern.
fn safe_url(url: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(url) else { return false };
    if u.scheme() != "https" {
        return false;
    }
    let Some(d) = u.host_str() else { return false };
    let d = d.to_ascii_lowercase();
    d.parse::<std::net::IpAddr>().is_err()
        && d.contains('.')
        && d != "localhost"
        && !d.ends_with(".local")
        && !d.ends_with(".internal")
}

pub fn unsubscribe(header: &str, post_header: &str) -> Result<Outcome> {
    let (https, mailto) = parse(header);
    if let Some(url) = https.filter(|u| safe_url(u)) {
        if one_click(post_header) {
            let client = reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(20))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(err)?;
            // Schlägt die Anfrage fehl, bleibt der Link zum Bestätigen im Browser.
            let sent = client
                .post(&url)
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body("List-Unsubscribe=One-Click")
                .send();
            if matches!(&sent, Ok(r) if r.status().is_success()) {
                return Ok(Outcome::Done);
            }
        }
        return Ok(Outcome::Browser(url));
    }
    Ok(match mailto {
        Some(m) => Outcome::Mailto(m),
        None => Outcome::None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zerlegt_header() {
        let (h, m) = parse("<mailto:unsub@x.de?subject=u>, <https://x.de/u?id=1>");
        assert_eq!(h.as_deref(), Some("https://x.de/u?id=1"));
        assert_eq!(m.as_deref(), Some("mailto:unsub@x.de?subject=u"));
    }

    #[test]
    fn lokale_adressen_werden_nie_angefragt() {
        assert!(safe_url("https://news.example.com/u"));
        assert!(!safe_url("https://localhost/u"));
        assert!(!safe_url("https://192.168.0.1/u"));
        assert!(!safe_url("http://news.example.com/u"));
    }

    #[test]
    fn ohne_header_nichts() {
        assert_eq!(unsubscribe("", "").unwrap(), Outcome::None);
    }
}
