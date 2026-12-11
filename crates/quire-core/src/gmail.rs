//! Gmail: Anmeldung (OAuth mit PKCE, nur Lesezugriff) und Abruf.
//!
//! Datenschutz: erst nur Header holen (format=metadata); den Text nur für
//! Absender, bei denen der Header nicht reicht.

use crate::store::Store;
use crate::{err, Result};
use base64::{engine::general_purpose, Engine};
use rand::{distributions::Alphanumeric, Rng};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const API: &str = "https://gmail.googleapis.com/gmail/v1/users/me";
const SCOPE: &str = "https://www.googleapis.com/auth/gmail.readonly";

const HEADERS: [&str; 7] = [
    "From",
    "Subject",
    "Date",
    "List-Unsubscribe",
    "List-Unsubscribe-Post",
    "List-Id",
    "Precedence",
];

pub struct Meta {
    pub id: String,
    pub internal_date: i64, // Sekunden
    pub snippet: String,
    pub labels: Vec<String>,
    pub headers: HashMap<String, String>, // klein geschrieben, unverändert (nicht dekodiert)
}

pub struct AuthSession {
    pub auth_url: String,
    listener: TcpListener,
    verifier: String,
    state: String,
    redirect: String,
    client_id: String,
    client_secret: String,
}

#[derive(Clone)]
pub struct Gmail {
    http: reqwest::blocking::Client,
    access: String,
}

fn random_string(n: usize) -> String {
    rand::thread_rng().sample_iter(&Alphanumeric).take(n).map(char::from).collect()
}

fn http() -> Result<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .user_agent("Quire/0.1")
        .build()
        .map_err(err)
}

// --- Anmeldung -------------------------------------------------------------------

/// Schritt 1: lokalen Empfänger starten und die Anmelde-Adresse bauen.
pub fn begin_auth(client_id: &str, client_secret: &str) -> Result<AuthSession> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(err)?;
    let port = listener.local_addr().map_err(err)?.port();
    let redirect = format!("http://127.0.0.1:{port}");
    let verifier = random_string(64);
    let challenge = general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let state = random_string(24);
    let url = reqwest::Url::parse_with_params(
        AUTH_URL,
        &[
            ("client_id", client_id),
            ("redirect_uri", redirect.as_str()),
            ("response_type", "code"),
            ("scope", SCOPE),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("access_type", "offline"),
            ("prompt", "consent"),
            ("state", state.as_str()),
        ],
    )
    .map_err(err)?;
    Ok(AuthSession {
        auth_url: url.to_string(),
        listener,
        verifier,
        state,
        redirect,
        client_id: client_id.into(),
        client_secret: client_secret.into(),
    })
}

/// Schritt 2: warten, bis der Browser zurückkommt, und Tokens in den Speicher legen.
pub fn finish_auth(session: AuthSession, store: &Store) -> Result<()> {
    session.listener.set_nonblocking(true).map_err(err)?;
    let deadline = Instant::now() + Duration::from_secs(300);
    let code = loop {
        if Instant::now() > deadline {
            return Err("Anmeldung nicht abgeschlossen (Zeit abgelaufen).".into());
        }
        match session.listener.accept() {
            Ok((mut stream, _)) => {
                stream.set_nonblocking(false).ok();
                stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                let url = reqwest::Url::parse(&format!("http://127.0.0.1{path}")).map_err(err)?;
                let q: HashMap<String, String> = url.query_pairs().into_owned().collect();
                let ok = q.get("state") == Some(&session.state) && q.contains_key("code");
                let body = if ok {
                    "<h2 style='font-family:Georgia,serif'>Quire ist verbunden.</h2><p>Du kannst dieses Fenster schließen.</p>"
                } else {
                    "<h2 style='font-family:Georgia,serif'>Anmeldung abgebrochen.</h2><p>Bitte in Quire erneut versuchen.</p>"
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(resp.as_bytes()).ok();
                if ok {
                    break q["code"].clone();
                }
                if let Some(e) = q.get("error") {
                    return Err(format!("Google hat die Anmeldung abgelehnt: {e}"));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(150));
            }
            Err(e) => return Err(err(e)),
        }
    };
    let resp: Value = http()?
        .post(TOKEN_URL)
        .form(&[
            ("code", code.as_str()),
            ("client_id", session.client_id.as_str()),
            ("client_secret", session.client_secret.as_str()),
            ("redirect_uri", session.redirect.as_str()),
            ("grant_type", "authorization_code"),
            ("code_verifier", session.verifier.as_str()),
        ])
        .send()
        .map_err(err)?
        .json()
        .map_err(err)?;
    let refresh = resp["refresh_token"].as_str().ok_or_else(|| {
        format!("Kein Token erhalten: {}", resp["error_description"].as_str().unwrap_or("unbekannter Fehler"))
    })?;
    store.set_setting("refresh_token", refresh)?;
    store.set_setting("access_token", resp["access_token"].as_str().unwrap_or(""))?;
    store.set_setting(
        "access_expires",
        &(chrono::Utc::now().timestamp() + resp["expires_in"].as_i64().unwrap_or(3000)).to_string(),
    )?;
    Ok(())
}

pub fn sign_out(store: &Store) -> Result<()> {
    for k in ["refresh_token", "access_token", "access_expires"] {
        store.delete_setting(k)?;
    }
    Ok(())
}

pub fn is_signed_in(store: &Store) -> bool {
    store.get_setting("refresh_token").is_some()
}

// --- Abruf -----------------------------------------------------------------------

impl Gmail {
    /// Gültiges Zugangs-Token besorgen (bei Bedarf erneuern).
    pub fn connect(store: &Store) -> Result<Gmail> {
        let refresh = store.get_setting("refresh_token").ok_or("Nicht angemeldet.")?;
        let now = chrono::Utc::now().timestamp();
        let expires: i64 = store.get_setting("access_expires").and_then(|s| s.parse().ok()).unwrap_or(0);
        let mut access = store.get_setting("access_token").unwrap_or_default();
        if access.is_empty() || expires < now + 60 {
            let id = store.get_setting("client_id").ok_or("Keine Google-Zugangsdaten hinterlegt.")?;
            let secret = store.get_setting("client_secret").unwrap_or_default();
            let resp: Value = http()?
                .post(TOKEN_URL)
                .form(&[
                    ("client_id", id.as_str()),
                    ("client_secret", secret.as_str()),
                    ("refresh_token", refresh.as_str()),
                    ("grant_type", "refresh_token"),
                ])
                .send()
                .map_err(err)?
                .json()
                .map_err(err)?;
            access = resp["access_token"]
                .as_str()
                .ok_or("Anmeldung abgelaufen – bitte erneut mit Google anmelden.")?
                .to_string();
            store.set_setting("access_token", &access)?;
            store.set_setting("access_expires", &(now + resp["expires_in"].as_i64().unwrap_or(3000)).to_string())?;
        }
        Ok(Gmail { http: http()?, access })
    }

    fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value> {
        let url = reqwest::Url::parse_with_params(&format!("{API}/{path}"), query).map_err(err)?;
        let mut last = String::new();
        for attempt in 0..3 {
            let resp = self.http.get(url.clone()).bearer_auth(&self.access).send().map_err(err)?;
            let status = resp.status();
            if status.is_success() {
                return resp.json().map_err(err);
            }
            last = format!("Gmail antwortete mit {status}");
            if status.as_u16() == 429 || status.is_server_error() {
                std::thread::sleep(Duration::from_millis(500 * (attempt + 1)));
                continue;
            }
            break;
        }
        Err(last)
    }

    /// IDs aller Mails der letzten `days` Tage (ohne Gesendet, Chats).
    pub fn list_ids(&self, days: u32, limit: usize) -> Result<Vec<String>> {
        let q = format!("newer_than:{days}d -in:sent -in:chats -in:drafts");
        let mut ids = Vec::new();
        let mut page: Option<String> = None;
        while ids.len() < limit {
            let mut query = vec![("q", q.as_str()), ("maxResults", "100")];
            if let Some(p) = page.as_deref() {
                query.push(("pageToken", p));
            }
            let v = self.get("messages", &query)?;
            if let Some(items) = v["messages"].as_array() {
                ids.extend(items.iter().filter_map(|m| m["id"].as_str().map(String::from)));
            }
            match v["nextPageToken"].as_str() {
                Some(t) => page = Some(t.to_string()),
                None => break,
            }
        }
        ids.truncate(limit);
        Ok(ids)
    }

    pub fn metadata(&self, id: &str) -> Result<Meta> {
        let mut q: Vec<(&str, &str)> = vec![("format", "metadata")];
        q.extend(HEADERS.iter().map(|h| ("metadataHeaders", *h)));
        let v = self.get(&format!("messages/{id}"), &q)?;
        let mut headers = HashMap::new();
        if let Some(list) = v["payload"]["headers"].as_array() {
            for h in list {
                if let (Some(n), Some(val)) = (h["name"].as_str(), h["value"].as_str()) {
                    headers.insert(n.to_lowercase(), val.to_string());
                }
            }
        }
        let labels = v["labelIds"]
            .as_array()
            .map(|a| a.iter().filter_map(|l| l.as_str().map(String::from)).collect())
            .unwrap_or_default();
        Ok(Meta {
            id: id.to_string(),
            internal_date: v["internalDate"].as_str().and_then(|s| s.parse::<i64>().ok()).unwrap_or(0) / 1000,
            snippet: crate::mime::decode_entities(v["snippet"].as_str().unwrap_or("")),
            labels,
            headers,
        })
    }

    /// Roh-HTML und Text einer Mail.
    pub fn body(&self, id: &str) -> Result<(String, String)> {
        let v = self.get(&format!("messages/{id}"), &[("format", "full")])?;
        Ok(crate::mime::extract_bodies(&v))
    }

    /// Mehrere Aufrufe gleichzeitig (höflich: 6 Verbindungen).
    pub fn parallel<T: Send, F>(&self, ids: &[String], f: F) -> Vec<(String, Result<T>)>
    where
        F: Fn(&Gmail, &str) -> Result<T> + Sync,
    {
        let chunk = ids.len().div_ceil(6).max(1);
        std::thread::scope(|s| {
            let handles: Vec<_> = ids
                .chunks(chunk)
                .map(|part| {
                    let f = &f;
                    s.spawn(move || part.iter().map(|id| (id.clone(), f(self, id))).collect::<Vec<_>>())
                })
                .collect();
            handles.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
        })
    }
}
