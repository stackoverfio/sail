//! Funzioni avanzate: ricerca completa, Gatekeeper e mittenti, contatti, bozze,
//! invio programmato, disiscrizione, anteprima e stampa, azioni dalle notifiche.

use std::collections::HashMap;

use base64::Engine;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_notification::{Action, ActionType, NotificationExt};

use crate::db::{ListOpts, Query, ThreadSummary};
use crate::mail::{self, Outgoing};
use crate::state::{AppState, Shared, Slot};
use crate::{blocking, load_raw};

// ---------------------------------------------------------------- lista e ricerca

/// Da dove leggere: una cartella, una cartella di sistema unificata, i Posticipati
/// oppure "tutto" (ricerche e cartelle smart).
fn sources(st: &AppState, account: &Option<String>, folder: &Option<String>, role: &Option<String>, view: &Option<String>) -> Vec<(String, String)> {
    let accounts: Vec<String> = match account {
        Some(a) => vec![a.clone()],
        // Le viste unificate saltano gli account esclusi in Impostazioni → Account.
        None => {
            let hidden = st.settings.lock().unwrap().unified_hidden.clone();
            let all: Vec<String> = st.accounts.lock().unwrap().iter().map(|a| a.email.clone()).collect();
            let shown: Vec<String> = all.iter().filter(|a| !hidden.contains(a)).cloned().collect();
            if shown.is_empty() { all } else { shown }
        }
    };
    let db = st.db.lock().unwrap();
    match view.as_deref() {
        Some("snoozed") => {
            return db.snoozed_sources().unwrap_or_default().into_iter().filter(|(a, _)| accounts.contains(a)).collect();
        }
        Some("all") => {
            let mut v = Vec::new();
            for a in &accounts {
                for f in db.folders(Some(a)).unwrap_or_default() {
                    if !["trash", "junk"].contains(&f.role.as_str()) {
                        v.push((a.clone(), f.name));
                    }
                }
            }
            return v;
        }
        _ => {}
    }
    let mut out = Vec::new();
    for a in &accounts {
        let f = match (folder, role) {
            (Some(f), _) => Some(f.clone()),
            // "Archivio" unificato: su Gmail l'archivio è "Tutti i messaggi".
            (None, Some(r)) if r == "archive" => db.folder_for_role(a, r).or_else(|| db.folder_for_role(a, "all")),
            (None, Some(r)) => db.folder_for_role(a, r),
            _ => None,
        };
        if let Some(f) = f {
            out.push((a.clone(), f));
        }
    }
    out
}

fn my_addresses(st: &AppState) -> Vec<String> {
    st.accounts.lock().unwrap().iter().map(|a| a.email.to_lowercase()).collect()
}

fn opts(st: &AppState, role: &Option<String>, folder: &Option<String>, view: &Option<String>, query: &str, offset: usize, limit: usize) -> ListOpts {
    let s = st.settings.lock().unwrap();
    let query = Query::parse(query);
    let is_inbox = role.as_deref() == Some("inbox") && folder.is_none() || folder.as_deref().map(|f| f.eq_ignore_ascii_case("INBOX")).unwrap_or(false);
    ListOpts {
        group: s.threads,
        offset,
        limit: if limit == 0 { 100 } else { limit.min(500) },
        include_snoozed: !query.is_empty() || view.as_deref() == Some("all"),
        only_snoozed: view.as_deref() == Some("snoozed"),
        gatekeeper: s.gatekeeper && is_inbox && query.is_empty(),
        my_addresses: my_addresses(st),
        query,
        server_hits: HashMap::new(),
    }
}

/// Lista conversazioni, a pagine (offset/limit), dalla cache locale.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn list_threads(
    app: tauri::AppHandle,
    state: tauri::State<'_, Shared>,
    account: Option<String>,
    folder: Option<String>,
    role: Option<String>,
    query: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
    view: Option<String>,
) -> Result<Vec<ThreadSummary>, String> {
    let st: &AppState = &state;
    let src = sources(st, &account, &folder, &role, &view);
    let o = opts(st, &role, &folder, &view, query.as_deref().unwrap_or(""), offset.unwrap_or(0), limit.unwrap_or(100));
    let list = st.db.lock().unwrap().list(&src, &o)?;

    // Cartella mai sincronizzata (non di sistema): la si aggiunge alla sync.
    if view.is_none() {
        let mut opened = st.opened.lock().unwrap();
        let added: Vec<(String, String)> = src.into_iter().filter(|s| opened.insert(s.clone())).collect();
        drop(opened);
        // Mai scaricata: la si sincronizza subito, in background, senza aspettare il giro completo.
        if !added.is_empty() && list.is_empty() {
            let st = state.inner().clone();
            std::thread::spawn(move || {
                for (account, folder) in added {
                    crate::sync::sync_one(&app, &st, &account, &folder);
                }
            });
        }
    }
    Ok(list)
}

/// Ricerca anche sul server: trova i messaggi che non sono (o non sono interi) nella cache,
/// ne scarica le intestazioni e restituisce la lista completa.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn search_remote(
    state: tauri::State<'_, Shared>,
    account: Option<String>,
    folder: Option<String>,
    role: Option<String>,
    query: String,
    limit: Option<usize>,
    view: Option<String>,
) -> Result<Vec<ThreadSummary>, String> {
    blocking(&state, move |st| {
        let src = sources(st, &account, &folder, &role, &view);
        let mut o = opts(st, &role, &folder, &view, &query, 0, limit.unwrap_or(200));
        if !o.query.words.is_empty() {
            let all_folders: HashMap<String, String> = {
                let db = st.db.lock().unwrap();
                src.iter().filter_map(|(a, _)| db.folder_for_role(a, "all").map(|f| (a.clone(), f))).collect()
            };
            for (a, f) in &src {
                let gmail = st.account(a).map(|c| c.is_gmail()).unwrap_or(false);
                // Su Gmail "Tutti i messaggi" contiene già tutto: si cerca lì e nelle altre si salta.
                if gmail && src.len() > 1 && all_folders.get(a).map(|x| x != f && src.contains(&(a.clone(), x.clone()))).unwrap_or(false) {
                    continue;
                }
                let uids = match st.with_session(a, Slot::Ui, |s| mail::search_text(s, f, &o.query.words, gmail)) {
                    Ok(u) => u,
                    Err(_) => continue,
                };
                let missing: Vec<u32> = {
                    let db = st.db.lock().unwrap();
                    let mut m: Vec<u32> = uids.iter().copied().filter(|u| !db.has_uid(a, f, *u)).collect();
                    m.sort_unstable_by(|x, y| y.cmp(x));
                    m.truncate(150);
                    m
                };
                if !missing.is_empty() {
                    let set = missing.iter().map(|u| u.to_string()).collect::<Vec<_>>().join(",");
                    if let Ok(h) = st.with_session(a, Slot::Ui, |s| {
                        s.examine(f).map_err(|e| e.to_string())?;
                        mail::fetch_headers_uid(s, f, &set)
                    }) {
                        st.db.lock().unwrap().insert_headers(a, f, &h)?;
                    }
                }
                o.server_hits.insert((a.clone(), f.clone()), uids);
            }
        }
        st.db.lock().unwrap().list(&src, &o)
    })
    .await
}

// ---------------------------------------------------------------- Gatekeeper e mittenti

#[derive(Serialize)]
pub struct PendingSender {
    email: String,
    name: String,
    count: u32,
}

/// Mittenti nuovi in Posta in arrivo, in attesa di essere accettati o bloccati.
#[tauri::command]
pub fn pending_senders(state: tauri::State<'_, Shared>) -> Result<Vec<PendingSender>, String> {
    let st: &AppState = &state;
    if !st.settings.lock().unwrap().gatekeeper {
        return Ok(vec![]);
    }
    let src = sources(st, &None, &None, &Some("inbox".into()), &None);
    let mine = my_addresses(st);
    let db = st.db.lock().unwrap();
    db.seed_known_senders()?;
    Ok(db
        .pending_senders(&src, &mine)?
        .into_iter()
        .map(|(email, name, count)| PendingSender { email, name, count })
        .collect())
}

/// Stato di un mittente: allowed (accetta), priority, blocked, "" (normale).
/// Bloccare sposta nel Cestino i suoi messaggi in Posta in arrivo.
#[tauri::command]
pub async fn sender_action(state: tauri::State<'_, Shared>, email: String, status: String) -> Result<(), String> {
    blocking(&state, move |st| {
        st.db.lock().unwrap().set_sender(&email, &status)?;
        if status == "blocked" {
            trash_from_sender(st, &email);
        }
        Ok(())
    })
    .await
}

/// Mittenti con uno stato (prioritari, bloccati, accettati), per le impostazioni.
#[tauri::command]
pub fn list_senders(state: tauri::State<'_, Shared>) -> Result<Vec<(String, String)>, String> {
    let mut v: Vec<(String, String)> = state.db.lock().unwrap().sender_map()?.into_iter().filter(|(_, s)| s != "allowed").collect();
    v.sort();
    Ok(v)
}

pub fn trash_from_sender(st: &AppState, email: &str) {
    let accounts: Vec<String> = st.accounts.lock().unwrap().iter().map(|a| a.email.clone()).collect();
    for a in accounts {
        let (inbox, trash) = {
            let db = st.db.lock().unwrap();
            (db.folder_for_role(&a, "inbox"), db.folder_for_role(&a, "trash"))
        };
        let (Some(inbox), Some(trash)) = (inbox, trash) else { continue };
        let uids = st.db.lock().unwrap().uids_from_sender(&a, &inbox, email).unwrap_or_default();
        if uids.is_empty() {
            continue;
        }
        let set = uids.iter().map(|u| u.to_string()).collect::<Vec<_>>().join(",");
        if st.with_session(&a, Slot::Sync, |s| mail::move_messages(s, &inbox, &set, &trash)).is_ok() {
            let _ = st.db.lock().unwrap().remove_local(&a, &inbox, &uids);
        }
    }
}

// ---------------------------------------------------------------- contatti

#[derive(Serialize)]
pub struct Contact {
    name: String,
    email: String,
}

#[tauri::command]
pub fn suggest_contacts(state: tauri::State<'_, Shared>, prefix: String) -> Result<Vec<Contact>, String> {
    if prefix.trim().len() < 1 {
        return Ok(vec![]);
    }
    Ok(state
        .db
        .lock()
        .unwrap()
        .contacts(&prefix, 8)?
        .into_iter()
        .map(|(name, email)| Contact { name, email })
        .collect())
}

// ---------------------------------------------------------------- bozze

/// Salva (o sostituisce) la bozza nella cartella Bozze dell'account.
#[tauri::command]
pub async fn save_draft(state: tauri::State<'_, Shared>, account: String, message: Outgoing) -> Result<(), String> {
    blocking(&state, move |st| {
        let id = message.message_id.clone().ok_or("Bozza senza Message-ID")?;
        let cfg = st.account(&account)?;
        let drafts = st.db.lock().unwrap().folder_for_role(&account, "drafts").ok_or("Questo account non ha una cartella Bozze")?;
        let raw = mail::draft_bytes(&cfg, message)?;
        st.with_session(&account, Slot::Ui, |s| mail::save_draft(s, &drafts, &raw, &format!("<{id}>")))?;
        st.opened.lock().unwrap().insert((account.clone(), drafts));
        st.request_sync();
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn delete_draft(state: tauri::State<'_, Shared>, account: String, message_id: String) -> Result<(), String> {
    blocking(&state, move |st| {
        let drafts = st.db.lock().unwrap().folder_for_role(&account, "drafts");
        if let Some(drafts) = drafts {
            let id = format!("<{}>", message_id.trim_matches(['<', '>']));
            st.with_session(&account, Slot::Ui, |s| mail::delete_by_message_id(s, &drafts, &id))?;
            st.request_sync();
        }
        Ok(())
    })
    .await
}

// ---------------------------------------------------------------- invio programmato

#[derive(Serialize)]
pub struct Scheduled {
    id: String,
    account: String,
    to: String,
    subject: String,
    send_at: i64,
    error: String,
}

#[tauri::command]
pub fn schedule_send(
    state: tauri::State<'_, Shared>,
    account: String,
    message: serde_json::Value,
    send_at: i64,
    follow_up_at: Option<i64>,
) -> Result<String, String> {
    let id = crate::new_message_id(&account);
    let payload = serde_json::json!({ "message": message, "follow_up_at": follow_up_at }).to_string();
    state.db.lock().unwrap().schedule(&id, &account, &payload, send_at)?;
    Ok(id)
}

#[tauri::command]
pub fn list_scheduled(state: tauri::State<'_, Shared>) -> Result<Vec<Scheduled>, String> {
    Ok(state
        .db
        .lock()
        .unwrap()
        .scheduled(false)?
        .into_iter()
        .map(|(id, account, payload, send_at, error)| {
            let v: serde_json::Value = serde_json::from_str(&payload).unwrap_or_default();
            Scheduled {
                id,
                account,
                to: v["message"]["to"].as_str().unwrap_or_default().to_string(),
                subject: v["message"]["subject"].as_str().unwrap_or_default().to_string(),
                send_at,
                error,
            }
        })
        .collect())
}

#[tauri::command]
pub fn cancel_scheduled(state: tauri::State<'_, Shared>, id: String) -> Result<serde_json::Value, String> {
    let db = state.db.lock().unwrap();
    let item = db.scheduled(false)?.into_iter().find(|x| x.0 == id);
    db.unschedule(&id)?;
    Ok(item
        .and_then(|(_, account, payload, _, _)| {
            let mut v: serde_json::Value = serde_json::from_str(&payload).ok()?;
            v["account"] = account.into();
            Some(v)
        })
        .unwrap_or_default())
}

/// Invia i messaggi programmati scaduti (chiamato dal ciclo di sincronizzazione).
pub fn send_due(st: &AppState) {
    let due = st.db.lock().unwrap().scheduled(true).unwrap_or_default();
    for (id, account, payload, _, _) in due {
        let v: serde_json::Value = serde_json::from_str(&payload).unwrap_or_default();
        let msg: Result<Outgoing, _> = serde_json::from_value(v["message"].clone());
        let follow = v["follow_up_at"].as_i64();
        let res = msg.map_err(|e| e.to_string()).and_then(|m| crate::send_now(st, &account, m, follow));
        let db = st.db.lock().unwrap();
        match res {
            Ok(()) => {
                let _ = db.unschedule(&id);
            }
            Err(e) => {
                let _ = db.schedule_error(&id, &e);
            }
        }
    }
}

// ---------------------------------------------------------------- disiscrizione

#[derive(Serialize)]
pub struct Unsubscribed {
    /// Disiscrizione già fatta (un clic o email inviata).
    done: bool,
    /// Pagina da aprire nel browser per completarla.
    url: Option<String>,
}

#[tauri::command]
pub async fn unsubscribe(state: tauri::State<'_, Shared>, account: String, folder: String, uid: u32) -> Result<Unsubscribed, String> {
    blocking(&state, move |st| {
        let raw = load_raw(st, &account, &folder, uid)?;
        let m = mail::parse_full(&account, &folder, uid, &raw)?;
        if let (Some(url), true) = (&m.unsubscribe_url, m.unsubscribe_one_click) {
            let ok = reqwest::blocking::Client::new()
                .post(url)
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body("List-Unsubscribe=One-Click")
                .send()
                .map(|r| r.status().is_success())
                .unwrap_or(false);
            if ok {
                return Ok(Unsubscribed { done: true, url: None });
            }
        }
        if let Some(to) = &m.unsubscribe_mailto {
            let (addr, query) = to.split_once('?').unwrap_or((to, ""));
            let subject = query
                .split('&')
                .find_map(|kv| kv.strip_prefix("subject="))
                .map(|s| s.replace("%20", " "))
                .unwrap_or_else(|| "unsubscribe".into());
            let out = Outgoing {
                to: addr.to_string(),
                cc: String::new(),
                bcc: String::new(),
                subject,
                html: "<p>unsubscribe</p>".into(),
                text: "unsubscribe".into(),
                attachments: vec![],
                in_reply_to: None,
                references: vec![],
                message_id: None,
            };
            if crate::send_now(st, &account, out, None).is_ok() {
                return Ok(Unsubscribed { done: true, url: None });
            }
        }
        match m.unsubscribe_url {
            Some(url) => Ok(Unsubscribed { done: false, url: Some(url) }),
            None => Err("Questo messaggio non indica come disiscriversi".into()),
        }
    })
    .await
}

// ---------------------------------------------------------------- anteprima e stampa

#[derive(Serialize)]
pub struct AttachmentData {
    name: String,
    mime: String,
    data: String,
}

#[tauri::command]
pub async fn attachment_data(state: tauri::State<'_, Shared>, account: String, folder: String, uid: u32, index: usize) -> Result<AttachmentData, String> {
    blocking(&state, move |st| {
        let raw = load_raw(st, &account, &folder, uid)?;
        let (name, bytes) = mail::attachment(&raw, index)?;
        if bytes.len() > 40_000_000 {
            return Err("Allegato troppo grande per l'anteprima".into());
        }
        let mime = mime_guess::from_path(&name).first_or_octet_stream().to_string();
        Ok(AttachmentData { name, mime, data: base64::engine::general_purpose::STANDARD.encode(bytes) })
    })
    .await
}

/// Apre una finestra con il messaggio e il dialogo di stampa di macOS.
#[tauri::command]
pub fn print_html(app: AppHandle, state: tauri::State<'_, Shared>, html: String) -> Result<(), String> {
    *state.print_html.lock().unwrap() = html;
    if let Some(w) = app.get_webview_window("print") {
        let _ = w.close();
    }
    tauri::WebviewWindowBuilder::new(&app, "print", tauri::WebviewUrl::App("print.html".into()))
        .title("Stampa")
        .inner_size(760.0, 900.0)
        .visible(true)
        .build()
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub fn print_payload(state: tauri::State<'_, Shared>) -> String {
    state.print_html.lock().unwrap().clone()
}

#[tauri::command]
pub fn print_now(window: tauri::WebviewWindow) -> Result<(), String> {
    #[cfg(desktop)]
    return window.print().map_err(|e| e.to_string());
    #[cfg(mobile)]
    {
        let _ = window;
        Err("Stampa non disponibile su iOS".into())
    }
}

// ---------------------------------------------------------------- notifiche con azioni

/// Azioni sulle notifiche dei nuovi messaggi: Archivia, Segna come letta, Rispondi.
/// Un clic sulla notifica apre la conversazione.
pub fn setup_notifications(app: &AppHandle, st: Shared) {
    let n = app.notification();
    let _ = n.register_action_types(vec![ActionType::builder("mail")
        .actions(vec![
            Action::builder("archive", "Archivia").build(),
            Action::builder("read", "Segna come letta").build(),
            Action::builder("reply", "Rispondi").build(),
        ])
        .build()]);
    let handle = app.clone();
    let _ = n.on_action(move |ev| {
        let Some(id) = ev.notification().map(|x| x.id()) else { return };
        let Some((account, folder, thread)) = st.notified.lock().unwrap().get(&id).cloned() else { return };
        let action = ev.action_id().to_string();
        let st = st.clone();
        let handle = handle.clone();
        std::thread::spawn(move || match action.as_str() {
            "archive" | "read" => {
                let _ = crate::do_thread_action(&st, &account, &folder, &thread, if action == "archive" { "done" } else { "read" });
                let _ = handle.emit("mail-updated", &account);
            }
            _ => {
                if let Some(w) = handle.get_webview_window("main") {
                    #[cfg(desktop)]
                    let _ = w.unminimize();
                    let _ = w.show();
                    let _ = w.set_focus();
                }
                let _ = handle.emit(
                    "open-thread",
                    serde_json::json!({ "account": account, "folder": folder, "thread_id": thread, "reply": action == "reply" }),
                );
            }
        });
    });
}

/// Notifica di un messaggio con le azioni; ricorda a quale conversazione si riferisce.
pub fn notify_message(app: &AppHandle, st: &AppState, account: &str, folder: &str, thread: &str, title: &str, body: &str) {
    let id: i32 = {
        let mut map = st.notified.lock().unwrap();
        if map.len() > 500 {
            map.clear();
        }
        let id = (crate::db::now() as i32).wrapping_mul(31).wrapping_add(map.len() as i32).abs();
        map.insert(id, (account.to_string(), folder.to_string(), thread.to_string()));
        id
    };
    let _ = app
        .notification()
        .builder()
        .id(id)
        .title(title)
        .body(body)
        .action_type_id("mail")
        .show();
}

