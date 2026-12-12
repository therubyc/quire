//! Quire – Desktop-Hülle (Tauri). Die Logik liegt in `quire-core`.

use quire_core::store::{MessageFull, MessageRow, Store};
use quire_core::unsub::{self, Outcome};
use quire_core::{gmail, sync};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;

struct AppState {
    store: Store,
}

type CmdResult<T> = Result<T, String>;

async fn blocking<T, F>(f: F) -> CmdResult<T>
where
    T: Send + 'static,
    F: FnOnce() -> CmdResult<T> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())?
}

fn open_url(app: &AppHandle, url: &str) -> CmdResult<()> {
    app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// --- Zustand --------------------------------------------------------------------

#[tauri::command]
fn status(state: State<AppState>) -> CmdResult<Value> {
    let s = &state.store;
    let counts: Vec<Value> = s
        .counts()?
        .into_iter()
        .map(|(status, total, unread)| json!({"status": status, "total": total, "unread": unread}))
        .collect();
    let tags: Vec<Value> = s.all_tags()?.into_iter().map(|(t, n)| json!({"tag": t, "count": n})).collect();
    let [(tagged, tagged_unread), (untagged, untagged_unread)] = s.tag_counts()?;
    Ok(json!({
        "tagged": {"total": tagged, "unread": tagged_unread},
        "untagged": {"total": untagged, "unread": untagged_unread},
        "unsubscribed": s.unsubscribed()?,
        "hasCredentials": s.get_setting("client_id").is_some(),
        "signedIn": gmail::is_signed_in(s),
        "counts": counts,
        "tags": tags,
        "lastSync": s.get_setting("last_sync"),
    }))
}

#[tauri::command]
fn save_credentials(state: State<AppState>, client_id: String, client_secret: String) -> CmdResult<()> {
    let id = client_id.trim();
    if id.is_empty() {
        return Err("Bitte die Client-ID eintragen.".into());
    }
    state.store.set_setting("client_id", id)?;
    state.store.set_setting("client_secret", client_secret.trim())
}

#[tauri::command]
async fn sign_in(app: AppHandle, state: State<'_, AppState>) -> CmdResult<()> {
    let store = state.store.clone();
    let id = store.get_setting("client_id").ok_or("Erst die Google-Zugangsdaten eintragen.")?;
    let secret = store.get_setting("client_secret").unwrap_or_default();
    let session = gmail::begin_auth(&id, &secret)?;
    open_url(&app, &session.auth_url)?;
    blocking(move || gmail::finish_auth(session, &store)).await
}

#[tauri::command]
fn sign_out(state: State<AppState>) -> CmdResult<()> {
    gmail::sign_out(&state.store)
}

/// `force`: alle Mails der letzten Tage neu einordnen („Neu einordnen“).
#[tauri::command]
async fn sync_now(app: AppHandle, state: State<'_, AppState>, days: Option<u32>, force: Option<bool>) -> CmdResult<Value> {
    let store = state.store.clone();
    let report = blocking(move || {
        let r = sync::sync(&store, days.unwrap_or(30), 400, force.unwrap_or(false), &|phase, done, total| {
            let _ = app.emit("sync-progress", json!({"phase": phase, "done": done, "total": total}));
        })?;
        store.set_setting("last_sync", &unix_now().to_string())?;
        Ok(r)
    })
    .await?;
    serde_json::to_value(report).map_err(|e| e.to_string())
}

/// Schreibt die Erkennungs-Merkmale (ohne Mailtexte) in den Downloads-Ordner und zeigt die Datei.
#[tauri::command]
fn export_data(app: AppHandle, state: State<AppState>) -> CmdResult<String> {
    let data = state.store.export_features()?;
    let dir = app.path().download_dir().map_err(|e| e.to_string())?;
    let path = dir.join(format!("quire-export-{}.json", unix_now()));
    std::fs::write(&path, serde_json::to_vec_pretty(&data).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let _ = app.opener().reveal_item_in_dir(&path);
    Ok(path.display().to_string())
}

// --- Mails ------------------------------------------------------------------------

#[tauri::command]
fn list_messages(state: State<AppState>, status: String, tag: Option<String>) -> CmdResult<Vec<MessageRow>> {
    state.store.list(&status, tag.as_deref())
}

#[tauri::command]
async fn open_message(state: State<'_, AppState>, id: String) -> CmdResult<Value> {
    let store = state.store.clone();
    blocking(move || {
        if !store.has_body(&id) && gmail::is_signed_in(&store) {
            // Text fehlt (z. B. nach manuellem Umsortieren) -> jetzt nachladen
            let g = gmail::Gmail::connect(&store)?;
            sync::load_body(&g, &store, &id)?;
        }
        let full: MessageFull = store.get(&id)?.ok_or("Mail nicht gefunden.")?;
        store.mark_read(&id, true)?;
        let highlights = store.highlights(&id)?;
        Ok(json!({"message": full, "highlights": highlights}))
    })
    .await
}

// --- Absender ---------------------------------------------------------------------

#[tauri::command]
fn list_senders(state: State<AppState>) -> CmdResult<Value> {
    let rules: Vec<Value> = state
        .store
        .rules()?
        .into_iter()
        .map(|(pattern, rule)| json!({"pattern": pattern, "rule": rule}))
        .collect();
    Ok(json!({"senders": state.store.senders()?, "rules": rules}))
}

#[tauri::command]
fn add_rule(state: State<AppState>, pattern: String, rule: String) -> CmdResult<()> {
    if rule != "allow" && rule != "block" {
        return Err("Unbekannte Regel.".into());
    }
    state.store.set_rule(&pattern, &rule)
}

#[tauri::command]
fn clear_rule(state: State<AppState>, pattern: String) -> CmdResult<()> {
    state.store.clear_rule(&pattern)
}

#[tauri::command]
fn decide_sender(state: State<AppState>, addr: String, is_newsletter: bool) -> CmdResult<()> {
    state.store.set_learned(&addr, is_newsletter)
}

// --- Tags & Markierungen ----------------------------------------------------------

#[tauri::command]
fn add_tag(state: State<AppState>, id: String, tag: String, whole_sender: Option<String>) -> CmdResult<()> {
    let tag = tag.trim().to_string();
    if tag.is_empty() {
        return Ok(());
    }
    state.store.add_tag(&id, &tag)?;
    if let Some(addr) = whole_sender {
        state.store.tag_sender(&addr, &tag)?;
    }
    Ok(())
}

/// Vor dem Taggen: wie viele Mails hat der Absender, und gilt der Tag schon für alle?
#[tauri::command]
fn sender_tag_info(state: State<AppState>, addr: String, tag: String) -> CmdResult<Value> {
    let (total, without, rule) = state.store.sender_tag_info(&addr, tag.trim())?;
    Ok(json!({"total": total, "without": without, "rule": rule}))
}

/// Tags, die der Absender sonst schon hat (für Vorschläge).
#[tauri::command]
fn sender_tags(state: State<AppState>, addr: String) -> CmdResult<Vec<String>> {
    state.store.sender_tags_of(&addr)
}

/// Bestellt die Newsletter dieser Absender ab (soweit die Mails Abmelde-Header haben).
/// Ergebnis je Absender: done | browser | mailto | none | nodata.
#[tauri::command]
async fn unsubscribe_senders(state: State<'_, AppState>, addrs: Vec<String>) -> CmdResult<Vec<Value>> {
    let store = state.store.clone();
    blocking(move || {
        let mut out = Vec::new();
        let mut conn: Option<gmail::Gmail> = None;
        for addr in addrs {
            // Fehlen die Abmelde-Header (Mail wurde vor diesem Update abgeglichen), jetzt nachladen.
            let mut found = store.unsub_headers(&addr);
            if found.is_none() {
                if let Some(id) = store.latest_id(&addr) {
                    if conn.is_none() {
                        conn = gmail::Gmail::connect(&store).ok();
                    }
                    if let Some(meta) = conn.as_ref().and_then(|g| g.metadata(&id).ok()) {
                        let h = meta.headers.get("list-unsubscribe").cloned().unwrap_or_default();
                        let p = meta.headers.get("list-unsubscribe-post").cloned().unwrap_or_default();
                        if !h.is_empty() {
                            store.set_unsub(&id, &h, &p)?;
                            found = Some((h, p));
                        }
                    }
                }
            }
            let r = match found {
                None => json!({"addr": addr, "result": "none"}),
                Some((h, post)) => match unsub::unsubscribe(&h, &post) {
                    Ok(Outcome::Done) => {
                        store.mark_unsubscribed(&addr, "auto")?;
                        json!({"addr": addr, "result": "done"})
                    }
                    Ok(Outcome::Browser(url)) => json!({"addr": addr, "result": "browser", "url": url}),
                    Ok(Outcome::Mailto(url)) => json!({"addr": addr, "result": "mailto", "url": url}),
                    Ok(Outcome::None) => json!({"addr": addr, "result": "none"}),
                    Err(e) => json!({"addr": addr, "result": "error", "error": e}),
                },
            };
            out.push(r);
        }
        Ok(out)
    })
    .await
}

/// Der Nutzer hat die Abmeldung im Browser/Mailprogramm selbst erledigt.
/// Alle Mails eines Absenders für die Leiste rechts.
#[tauri::command]
fn sender_messages(state: State<AppState>, addr: String) -> CmdResult<Vec<Value>> {
    Ok(state
        .store
        .sender_messages(&addr)?
        .into_iter()
        .map(|(id, subject, received, read, status)| json!({"id": id, "subject": subject, "received": received, "read": read, "status": status}))
        .collect())
}

#[tauri::command]
fn confirm_unsubscribed(state: State<AppState>, addr: String) -> CmdResult<()> {
    state.store.mark_unsubscribed(&addr, "manual")
}

#[tauri::command]
fn remove_tag(state: State<AppState>, id: String, tag: String) -> CmdResult<()> {
    state.store.remove_tag(&id, &tag)
}

#[tauri::command]
fn add_highlight(state: State<AppState>, id: String, text: String, color: String) -> CmdResult<i64> {
    state.store.add_highlight(&id, &text, &color)
}

#[tauri::command]
fn delete_highlight(state: State<AppState>, id: i64) -> CmdResult<()> {
    state.store.delete_highlight(id)
}

#[tauri::command]
fn all_highlights(state: State<AppState>) -> CmdResult<Vec<Value>> {
    Ok(state
        .store
        .all_highlights()?
        .into_iter()
        .map(|(h, subject)| json!({"id": h.id, "msgId": h.msg_id, "text": h.text, "color": h.color, "created": h.created, "subject": subject}))
        .collect())
}

#[tauri::command]
fn open_external(app: AppHandle, url: String) -> CmdResult<()> {
    let ok = ["https://", "http://", "mailto:"].iter().any(|p| url.starts_with(p));
    if !ok {
        return Err("Dieser Link-Typ wird nicht geöffnet.".into());
    }
    open_url(&app, &url)
}

// --- Start ------------------------------------------------------------------------

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&dir)?;
            let store = Store::open(&dir.join("quire.db")).map_err(|e| e.to_string())?;
            app.manage(AppState { store });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            status,
            save_credentials,
            sign_in,
            sign_out,
            sync_now,
            export_data,
            list_messages,
            open_message,
            list_senders,
            add_rule,
            clear_rule,
            decide_sender,
            add_tag,
            remove_tag,
            sender_tag_info,
            sender_tags,
            unsubscribe_senders,
            confirm_unsubscribed,
            sender_messages,
            add_highlight,
            delete_highlight,
            all_highlights,
            open_external,
        ])
        .run(tauri::generate_context!())
        .expect("Quire konnte nicht gestartet werden");
}
