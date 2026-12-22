// Sail: client di posta in Rust + Tauri 2.
// Il processo Rust fa da "core": account,
// sincronizzazione, cache e invio. La WebView mostra l'interfaccia.

mod db;
mod features;
mod google;
mod idle;
mod log;
mod mail;
mod mcp;
mod profile;
mod settings;
mod state;
mod sync;
mod syncerr;

use std::collections::HashMap;
use std::sync::Arc;

use mail::{AccountConfig, Credential, Folder, FullMessage, Outgoing};
use serde::Serialize;
use settings::Settings;
use state::{AppState, Shared, Slot};
use tauri::Manager;
use tauri_plugin_opener::OpenerExt;

const EMBEDDED_CLIENT_ID: &str = env!("SAIL_GOOGLE_CLIENT_ID");
const EMBEDDED_CLIENT_SECRET: &str = env!("SAIL_GOOGLE_CLIENT_SECRET");

async fn blocking<T: Send + 'static>(
    st: &Shared,
    f: impl FnOnce(&AppState) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let st = st.clone();
    tauri::async_runtime::spawn_blocking(move || f(&st))
        .await
        .map_err(|e| e.to_string())?
}

// ---------------------------------------------------------------- stato iniziale

#[derive(Serialize)]
struct BootState {
    accounts: Vec<AccountConfig>,
    settings: Settings,
    google_configured: bool,
    version: String,
}

#[tauri::command]
fn get_state(app: tauri::AppHandle, state: tauri::State<'_, Shared>) -> BootState {
    BootState {
        accounts: state.accounts.lock().unwrap().clone(),
        settings: state.settings.lock().unwrap().clone(),
        google_configured: !EMBEDDED_CLIENT_ID.is_empty() && !EMBEDDED_CLIENT_SECRET.is_empty(),
        version: app.package_info().version.to_string(),
    }
}

// ---------------------------------------------------------------- account

#[tauri::command]
async fn setup_account(
    state: tauri::State<'_, Shared>,
    mut config: AccountConfig,
    password: String,
) -> Result<AccountConfig, String> {
    let password = password.trim().to_string();
    blocking(&state, move |st| {
        config.auth = "password".into();
        // Verifica le credenziali prima di salvarle.
        let session = mail::connect(&config, &Credential::Password(password.clone()))?;
        st.store_secret(&config.email, &password)?;
        // Ricollegando un account già presente si tiene il titolo scelto dall'utente.
        config.title = st.account(&config.email).ok().and_then(|a| a.title);
        let config = st.upsert_account(config)?;
        st.put_session(&config.email, Slot::Ui, session);
        st.sync_errors.lock().unwrap().remove(&config.email);
        st.request_sync();
        Ok(config)
    })
    .await
}

/// Accesso a Gmail con OAuth Google: apre il browser, attende il consenso,
/// verifica IMAP con XOAUTH2 e salva l'account.
#[tauri::command]
async fn google_sign_in(
    app: tauri::AppHandle,
    state: tauri::State<'_, Shared>,
    client_id: Option<String>,
    client_secret: Option<String>,
    reconnect: Option<String>,
) -> Result<AccountConfig, String> {
    // Ricollegamento di un account esistente: si usa il client OAuth con cui era stato collegato.
    let (client_id, client_secret) = match reconnect.as_deref().and_then(|e| state.account(e).ok()) {
        Some(a) if client_id.is_none() => (a.oauth_client_id, a.oauth_client_secret),
        _ => (client_id, client_secret),
    };
    let pick = |given: Option<String>, builtin: &str| {
        given.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| builtin.to_string())
    };
    let client_id = pick(client_id, EMBEDDED_CLIENT_ID);
    let client_secret = pick(client_secret, EMBEDDED_CLIENT_SECRET);
    if client_id.is_empty() || client_secret.is_empty() {
        return Err("Accesso con Google non configurato: manca il file google_oauth.json (vedi README)".into());
    }
    blocking(&state, move |st| {
        let signin = google::sign_in(&client_id, &client_secret, |url| {
            app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
        })?;
        if let Some(want) = &reconnect {
            if !signin.email.eq_ignore_ascii_case(want) {
                return Err(format!("Hai scelto {} su Google, ma l'account da ricollegare è {want}: riprova scegliendo quello giusto", signin.email));
            }
        }
        let config = AccountConfig {
            email: signin.email.clone(),
            name: signin.name.clone(),
            username: signin.email.clone(),
            imap_host: "imap.gmail.com".into(),
            imap_port: 993,
            smtp_host: "smtp.gmail.com".into(),
            smtp_port: 465,
            auth: "google".into(),
            oauth_client_id: Some(client_id),
            oauth_client_secret: Some(client_secret),
            color: None,
            title: None,
        };
        let token = signin.tokens.access_token.clone();
        let session = mail::connect(&config, &Credential::Bearer(token.clone()))?;
        st.store_secret(&config.email, signin.tokens.refresh_token.as_deref().unwrap_or_default())?;
        st.set_token(&config.email, token, signin.tokens.expires_at);
        let mut config = config;
        config.title = st.account(&config.email).ok().and_then(|a| a.title);
        let config = st.upsert_account(config)?;
        st.put_session(&config.email, Slot::Ui, session);
        st.sync_errors.lock().unwrap().remove(&config.email);
        st.request_sync();
        Ok(config)
    })
    .await
}

#[tauri::command]
async fn remove_account(state: tauri::State<'_, Shared>, email: String) -> Result<(), String> {
    blocking(&state, move |st| profile::remove_account(st, &email)).await
}

/// Gestione cartelle: create (name = cartella madre, "" per la radice; new_name = nome),
/// rename (name = cartella, new_name = nuovo nome), delete, empty (svuota Cestino/Spam).
#[tauri::command]
async fn folder_action(
    state: tauri::State<'_, Shared>,
    account: String,
    action: String,
    name: String,
    new_name: Option<String>,
) -> Result<String, String> {
    blocking(&state, move |st| {
        let arg = new_name.unwrap_or_default().trim().to_string();
        if (action == "create" || action == "rename") && arg.is_empty() {
            return Err("Nome della cartella vuoto".into());
        }
        crate::slog!("CARTELLA {account}: {action} {name} {arg}");
        let full = st.with_session(&account, Slot::Ui, |s| mail::folder_op(s, &action, &name, &arg))?;
        if action == "empty" {
            let mut db = st.db.lock().unwrap();
            let v = db.uidvalidity(&account, &name);
            db.reset_folder(&account, &name, v)?;
        } else {
            let folders = st.with_session(&account, Slot::Ui, |s| mail::list_folders(s, &account))?;
            st.db.lock().unwrap().replace_folders(&account, &folders)?;
        }
        st.request_sync();
        Ok(full)
    })
    .await
}

/// Cerca un aggiornamento nelle Release di GitHub (latest.json firmato).
#[cfg(desktop)]
#[tauri::command]
async fn check_update(app: tauri::AppHandle) -> Result<Option<serde_json::Value>, String> {
    use tauri_plugin_updater::UpdaterExt;
    let update = app.updater().map_err(|e| e.to_string())?.check().await.map_err(|e| {
        crate::slog!("AGGIORNAMENTI controllo fallito: {e}");
        e.to_string()
    })?;
    Ok(update.map(|u| {
        serde_json::json!({ "version": u.version, "current": u.current_version, "notes": u.body.unwrap_or_default() })
    }))
}

/// Scarica e installa l'aggiornamento (verificando la firma), poi riavvia Sail.
#[cfg(desktop)]
#[tauri::command]
async fn install_update(app: tauri::AppHandle) -> Result<(), String> {
    use tauri_plugin_updater::UpdaterExt;
    let update = app.updater().map_err(|e| e.to_string())?.check().await.map_err(|e| e.to_string())?;
    let Some(update) = update else { return Err("Nessun aggiornamento disponibile".into()) };
    crate::slog!("AGGIORNAMENTI installo {} (da {})", update.version, update.current_version);
    update.download_and_install(|_, _| {}, || {}).await.map_err(|e| {
        crate::slog!("AGGIORNAMENTI installazione fallita: {e}");
        e.to_string()
    })?;
    app.restart();
}

/// Su iPhone/iPad gli aggiornamenti arrivano reinstallando l'app (AltStore).
#[cfg(mobile)]
#[tauri::command]
async fn check_update() -> Result<Option<serde_json::Value>, String> {
    Ok(None)
}

#[cfg(mobile)]
#[tauri::command]
async fn install_update() -> Result<(), String> {
    Err("Aggiornamenti automatici non disponibili su iOS".into())
}

/// Legge un piccolo file di testo scelto dall'utente (il JSON del client Google).
#[tauri::command]
fn read_text_file(path: String) -> Result<String, String> {
    let meta = std::fs::metadata(&path).map_err(|e| e.to_string())?;
    if meta.len() > 64 * 1024 {
        return Err("File troppo grande".into());
    }
    std::fs::read_to_string(&path).map_err(|e| e.to_string())
}

/// Percorso del file di log, per "Mostra log" nelle Impostazioni.
#[tauri::command]
fn log_path() -> Option<String> {
    log::path().map(|p| p.to_string_lossy().into_owned())
}

/// Nuova password per le app di un account IMAP: si verifica sul server prima di salvarla.
#[tauri::command]
async fn update_password(state: tauri::State<'_, Shared>, email: String, password: String) -> Result<(), String> {
    // Spazi o a capo copiati insieme alla password non ne fanno parte.
    let password = password.trim().to_string();
    blocking(&state, move |st| {
        let cfg = st.account(&email)?;
        let session = mail::connect(&cfg, &Credential::Password(password.clone()))?;
        st.store_secret(&email, &password)?;
        st.put_session(&email, Slot::Ui, session);
        st.sync_errors.lock().unwrap().remove(&email);
        st.request_sync();
        Ok(())
    })
    .await
}

#[tauri::command]
fn update_account(
    state: tauri::State<'_, Shared>,
    email: String,
    name: String,
    color: Option<String>,
    title: Option<String>,
) -> Result<AccountConfig, String> {
    let mut cfg = state.account(&email)?;
    cfg.name = name;
    cfg.color = color;
    cfg.title = title.map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
    state.upsert_account(cfg)
}

// ---------------------------------------------------------------- lettura dalla cache

#[tauri::command]
fn list_folders(state: tauri::State<'_, Shared>) -> Result<Vec<Folder>, String> {
    state.db.lock().unwrap().folders(None)
}

/// Non lette per (account, cartella), per i contatori della barra laterale.
#[tauri::command]
fn unread_counts(state: tauri::State<'_, Shared>) -> Result<Vec<(String, String, u32)>, String> {
    state.db.lock().unwrap().unread_counts()
}

/// Corpo completo di un messaggio: dalla cache, altrimenti dal server (e poi in cache).
pub fn load_raw(st: &AppState, account: &str, folder: &str, uid: u32) -> Result<Vec<u8>, String> {
    load_raw_with(st, account, folder, uid, Slot::Ui)
}

fn load_raw_with(st: &AppState, account: &str, folder: &str, uid: u32, slot: Slot) -> Result<Vec<u8>, String> {
    if let Some(raw) = st.db.lock().unwrap().body(account, folder, uid) {
        return Ok(raw);
    }
    let raw = st.with_session(account, slot, |s| mail::fetch_raw(s, folder, uid))?;
    let text = mail::plain_text(&raw);
    let db = st.db.lock().unwrap();
    db.store_body(account, folder, uid, &raw)?;
    db.store_text(account, folder, uid, &text)?;
    Ok(raw)
}

/// Messaggi di una conversazione, dal più vecchio. `thread_id` può essere "uid:<n>"
/// (un solo messaggio di `folder`). Lo stesso messaggio può stare in più cartelle
/// (es. Gmail "Tutti i messaggi"): si tiene la copia in `folder`, poi quelle non "all".
pub fn thread_messages(db: &db::Db, account: &str, folder: &str, thread_id: &str) -> Result<Vec<db::ThreadMember>, String> {
    let members = if let Some(uid) = thread_id.strip_prefix("uid:") {
        let uid: u32 = uid.parse().map_err(|_| "UID non valido")?;
        db.member(account, folder, uid)?.into_iter().collect::<Vec<_>>()
    } else {
        db.thread_members(account, thread_id)?
    };
    let mut chosen: Vec<db::ThreadMember> = Vec::new();
    for m in members {
        let rank = |x: &db::ThreadMember| if x.folder == folder { 0 } else if x.role == "all" { 2 } else { 1 };
        match chosen.iter_mut().find(|c| !m.message_id.is_empty() && c.message_id == m.message_id) {
            Some(c) if rank(&m) < rank(c) => *c = m,
            Some(_) => {}
            None => chosen.push(m),
        }
    }
    chosen.sort_by_key(|m| m.date);
    Ok(chosen)
}

#[tauri::command]
async fn get_thread(
    state: tauri::State<'_, Shared>,
    account: String,
    folder: String,
    thread_id: String,
    // false per il precaricamento delle conversazioni vicine: non segna come lette
    // e scarica i corpi su una connessione a parte.
    open: Option<bool>,
) -> Result<Vec<FullMessage>, String> {
    let open = open.unwrap_or(true);
    let state_arc: Shared = state.inner().clone();
    blocking(&state, move |st| {
        let chosen = thread_messages(&st.db.lock().unwrap(), &account, &folder, &thread_id)?;

        let mut out = Vec::new();
        for m in &chosen {
            let raw = load_raw_with(st, &account, &m.folder, m.uid, if open { Slot::Ui } else { Slot::Prefetch })?;
            let mut full = mail::parse_full(&account, &m.folder, m.uid, &raw)?;
            full.seen = m.seen;
            full.flagged = m.flagged;
            out.push(full);
        }

        if open && st.settings.lock().unwrap().mark_read_on_open {
            let mut by_folder: HashMap<String, Vec<u32>> = HashMap::new();
            for m in chosen.iter().filter(|m| !m.seen) {
                by_folder.entry(m.folder.clone()).or_default().push(m.uid);
            }
            // Segnata come letta subito in locale; il server si aggiorna in background,
            // così l'apertura non aspetta il giro di rete.
            for (f, uids) in &by_folder {
                st.db.lock().unwrap().set_flags_local(&account, f, uids, "seen", true)?;
            }
            if !by_folder.is_empty() {
                let st2 = state_arc.clone();
                let account = account.clone();
                std::thread::spawn(move || {
                    for (f, uids) in by_folder {
                        let set = uids.iter().map(|u| u.to_string()).collect::<Vec<_>>().join(",");
                        if st2.with_session(&account, Slot::Ui, |s| mail::store_flag(s, &f, &set, "\\Seen", true)).is_err() {
                            let _ = st2.db.lock().unwrap().set_flags_local(&account, &f, &uids, "seen", false);
                        }
                    }
                });
            }
        }
        Ok(out)
    })
    .await
}

// ---------------------------------------------------------------- azioni

/// Azione su una conversazione nella cartella corrente:
/// read, unread, flag/pin, unflag/unpin, archive, done, trash, junk, inbox, move:<cartella>,
/// snooze:<timestamp>, unsnooze, mute, unmute.
#[tauri::command]
async fn thread_action(
    state: tauri::State<'_, Shared>,
    account: String,
    folder: String,
    thread_id: String,
    action: String,
) -> Result<(), String> {
    blocking(&state, move |st| do_thread_action(st, &account, &folder, &thread_id, &action)).await
}

pub fn do_thread_action(st: &AppState, account: &str, folder: &str, thread_id: &str, action: &str) -> Result<(), String> {
    // Azioni solo locali: non toccano il server.
    if let Some(ts) = action.strip_prefix("snooze:") {
        let until: i64 = ts.parse().map_err(|_| "Data non valida")?;
        return st.db.lock().unwrap().snooze(account, thread_id, folder, until);
    }
    match action {
        "unsnooze" => return st.db.lock().unwrap().unsnooze(account, thread_id),
        "mute" | "unmute" => {
            st.db.lock().unwrap().set_muted(account, thread_id, action == "mute")?;
            if action == "mute" {
                let _ = do_thread_action(st, account, folder, thread_id, "read");
            }
            return Ok(());
        }
        "done" => {
            let _ = do_thread_action(st, account, folder, thread_id, "read");
            return do_thread_action(st, account, folder, thread_id, "archive");
        }
        _ => {}
    }
    let uids = st.db.lock().unwrap().thread_uids_in_folder(account, folder, thread_id)?;
    if uids.is_empty() {
        return Err("Conversazione non trovata nella cache: aggiorna e riprova".into());
    }
    apply_to_uids(st, account, folder, &uids, action)
}

/// Segna come lette molte conversazioni con un solo comando IMAP per cartella.
#[tauri::command]
async fn mark_threads_read(state: tauri::State<'_, Shared>, items: Vec<(String, String, String)>) -> Result<usize, String> {
    blocking(&state, move |st| {
        let mut groups: HashMap<(String, String), Vec<u32>> = HashMap::new();
        {
            let db = st.db.lock().unwrap();
            for (account, folder, thread_id) in &items {
                let uids = db.thread_uids_in_folder(account, folder, thread_id)?;
                groups.entry((account.clone(), folder.clone())).or_default().extend(uids);
            }
        }
        for ((account, folder), uids) in groups {
            for chunk in uids.chunks(500) {
                let set = chunk.iter().map(|u| u.to_string()).collect::<Vec<_>>().join(",");
                st.with_session(&account, Slot::Ui, |s| mail::store_flag(s, &folder, &set, "\\Seen", true))?;
                st.db.lock().unwrap().set_flags_local(&account, &folder, chunk, "seen", true)?;
            }
        }
        Ok(items.len())
    })
    .await
}

/// Azione su un solo messaggio di una conversazione: read, unread, flag, unflag,
/// archive, trash, junk, inbox, move:<cartella>.
#[tauri::command]
async fn message_action(state: tauri::State<'_, Shared>, account: String, folder: String, uid: u32, action: String) -> Result<(), String> {
    blocking(&state, move |st| apply_to_uids(st, &account, &folder, &[uid], &action)).await
}

fn apply_to_uids(st: &AppState, account: &str, folder: &str, uids: &[u32], action: &str) -> Result<(), String> {
    let uids = uids.to_vec();
    let set = uids.iter().map(|u| u.to_string()).collect::<Vec<_>>().join(",");
    let flag = |flag: &str, on: bool, which: &[u32], column: &str| -> Result<(), String> {
        let set = which.iter().map(|u| u.to_string()).collect::<Vec<_>>().join(",");
        st.with_session(account, Slot::Ui, |s| mail::store_flag(s, folder, &set, flag, on))?;
        st.db.lock().unwrap().set_flags_local(account, folder, which, column, on)
    };
    match action {
        "read" => flag("\\Seen", true, &uids, "seen")?,
        "unread" => flag("\\Seen", false, &uids[uids.len() - 1..], "seen")?,
        "flag" | "pin" => flag("\\Flagged", true, &uids[uids.len() - 1..], "flagged")?,
        "unflag" | "unpin" => flag("\\Flagged", false, &uids, "flagged")?,
        other => {
            let target = {
                let db = st.db.lock().unwrap();
                match other {
                    // Gmail non ha "Archivio": archiviare = spostare in "Tutti i messaggi".
                    "archive" => db.folder_for_role(account, "archive").or_else(|| db.folder_for_role(account, "all")),
                    "trash" | "junk" | "inbox" => db.folder_for_role(account, other),
                    _ => other.strip_prefix("move:").map(|s| s.to_string()),
                }
            }
            .ok_or_else(|| format!("Nessuna cartella adatta per \"{other}\" su questo account"))?;
            if target == folder {
                return Err("La conversazione è già in quella cartella".into());
            }
            st.with_session(account, Slot::Ui, |s| mail::move_messages(s, folder, &set, &target))?;
            st.db.lock().unwrap().remove_local(account, folder, &uids)?;
            st.opened.lock().unwrap().insert((account.to_string(), target));
            st.request_sync();
        }
    }
    Ok(())
}

/// Invia un messaggio. Con `follow_up_at` avvisa a quella data se nessuno ha risposto.
#[tauri::command]
async fn send_message(
    state: tauri::State<'_, Shared>,
    account: String,
    message: Outgoing,
    follow_up_at: Option<i64>,
) -> Result<(), String> {
    blocking(&state, move |st| send_now(st, &account, message, follow_up_at)).await
}

pub fn new_message_id(account: &str) -> String {
    let mut b = [0u8; 12];
    let _ = getrandom::getrandom(&mut b);
    let host = account.split('@').nth(1).unwrap_or("sail.local");
    format!("{}@{host}", b.iter().map(|x| format!("{x:02x}")).collect::<String>())
}

pub fn send_now(st: &AppState, account: &str, mut message: Outgoing, follow_up_at: Option<i64>) -> Result<(), String> {
    let mut cfg = st.account(account)?;
    if let Some(name) = st.settings.lock().unwrap().sender_names.get(account).filter(|n| !n.trim().is_empty()) {
        cfg.name = name.clone();
    }
    let id = message.message_id.clone().unwrap_or_else(|| new_message_id(account));
    message.message_id = Some(id.clone());
    let subject = message.subject.clone();
    let cred = st.credential(&cfg)?;
    let raw = mail::send(&cfg, &cred, message)?;
    // Gmail salva da solo una copia in "Inviati"; gli altri server no.
    if !cfg.is_gmail() {
        let sent = st.db.lock().unwrap().folder_for_role(account, "sent");
        if let Some(sent) = sent {
            let _ = st.with_session(account, Slot::Ui, |s| mail::append_to_folder(s, &sent, &raw));
        }
    }
    // La bozza salvata automaticamente con lo stesso Message-ID non serve più.
    let drafts = st.db.lock().unwrap().folder_for_role(account, "drafts");
    if let Some(drafts) = drafts {
        let _ = st.with_session(account, Slot::Ui, |s| mail::delete_by_message_id(s, &drafts, &format!("<{id}>")));
    }
    if let Some(due) = follow_up_at {
        st.db.lock().unwrap().add_followup(account, &format!("<{id}>"), &subject, due)?;
    }
    st.request_sync();
    Ok(())
}

fn attachment_bytes(st: &AppState, account: &str, folder: &str, uid: u32, index: usize) -> Result<(String, Vec<u8>), String> {
    let raw = load_raw(st, account, folder, uid)?;
    mail::attachment(&raw, index)
}

#[tauri::command]
async fn open_attachment(
    app: tauri::AppHandle,
    state: tauri::State<'_, Shared>,
    account: String,
    folder: String,
    uid: u32,
    index: usize,
) -> Result<(), String> {
    blocking(&state, move |st| {
        let (name, bytes) = attachment_bytes(st, &account, &folder, uid, index)?;
        let dir = std::env::temp_dir().join("sail").join(format!("{uid}-{index}"));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let safe = name.replace(['/', '\\'], "_");
        let path = dir.join(safe);
        std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
        app.opener().open_path(path.to_string_lossy(), None::<&str>).map_err(|e| e.to_string())
    })
    .await
}

#[tauri::command]
async fn save_attachment(
    state: tauri::State<'_, Shared>,
    account: String,
    folder: String,
    uid: u32,
    index: usize,
    path: String,
) -> Result<(), String> {
    blocking(&state, move |st| {
        let (_, bytes) = attachment_bytes(st, &account, &folder, uid, index)?;
        std::fs::write(&path, bytes).map_err(|e| e.to_string())
    })
    .await
}

// ---------------------------------------------------------------- impostazioni e sync

#[tauri::command]
fn save_settings(state: tauri::State<'_, Shared>, mut settings: Settings) -> Result<(), String> {
    let mut current = state.settings.lock().unwrap();
    // Il token MCP cambia solo con `mcp_token`: una copia vecchia dell'interfaccia non lo sovrascrive.
    settings.mcp_token = current.mcp_token.clone();
    *current = settings;
    drop(current);
    state.save_settings()?;
    state.request_sync();
    Ok(())
}

/// Token del server MCP: lo crea se manca, oppure ne genera uno nuovo con `regenerate`
/// (il vecchio smette subito di funzionare).
#[tauri::command]
fn mcp_token(state: tauri::State<'_, Shared>, regenerate: bool) -> Result<String, String> {
    let mut s = state.settings.lock().unwrap();
    if regenerate || s.mcp_token.is_empty() {
        s.mcp_token = mcp::new_token()?;
        drop(s);
        state.save_settings()?;
        crate::slog!("MCP token {}", if regenerate { "rigenerato" } else { "creato" });
        return Ok(state.settings.lock().unwrap().mcp_token.clone());
    }
    Ok(s.mcp_token.clone())
}

/// Percorso dell'eseguibile, per la configurazione del client MCP.
#[tauri::command]
fn mcp_command() -> Option<String> {
    std::env::current_exe().ok().map(|p| p.to_string_lossy().into_owned())
}

#[tauri::command]
fn sync_now(state: tauri::State<'_, Shared>) {
    state.request_sync();
}

#[derive(Serialize)]
struct SyncStatus {
    syncing: bool,
    last_sync: i64,
    errors: HashMap<String, syncerr::SyncError>,
    /// Ultima sincronizzazione riuscita di ogni account: (quando, durata in ms).
    accounts: HashMap<String, (i64, u64)>,
    cached_messages: u64,
    cached_bodies: u64,
    cache_bytes: u64,
}

#[tauri::command]
fn sync_status(state: tauri::State<'_, Shared>) -> SyncStatus {
    let (m, b) = state.db.lock().unwrap().stats();
    let bytes = ["cache.sqlite", "cache.sqlite-wal"]
        .iter()
        .filter_map(|f| std::fs::metadata(state.dir.join(f)).ok())
        .map(|m| m.len())
        .sum();
    SyncStatus {
        syncing: *state.syncing.lock().unwrap(),
        last_sync: *state.last_sync.lock().unwrap(),
        errors: state.sync_errors.lock().unwrap().clone(),
        accounts: state.sync_ok.lock().unwrap().clone(),
        cached_messages: m,
        cached_bodies: b,
        cache_bytes: bytes,
    }
}

#[tauri::command]
fn clear_cache(state: tauri::State<'_, Shared>) -> Result<(), String> {
    state.db.lock().unwrap().clear()?;
    state.request_sync();
    Ok(())
}

#[cfg(desktop)]
/// Barra dei menu di macOS, con "Impostazioni…" (⌘,) nel menu Sail come nelle app Mac.
fn build_menu(app: &tauri::AppHandle) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem as P, Submenu};
    let settings = MenuItem::with_id(app, "settings", "Impostazioni…", true, Some("CmdOrCtrl+,"))?;
    let compose = MenuItem::with_id(app, "compose", "Nuovo messaggio", true, Some("CmdOrCtrl+N"))?;
    let sync = MenuItem::with_id(app, "sync", "Controlla nuova posta", true, Some("CmdOrCtrl+Shift+N"))?;
    let app_menu = Submenu::with_items(
        app,
        "Sail",
        true,
        &[
            &P::about(app, Some("Informazioni su Sail"), None)?,
            &P::separator(app)?,
            &settings,
            &P::separator(app)?,
            &P::services(app, None)?,
            &P::separator(app)?,
            &P::hide(app, Some("Nascondi Sail"))?,
            &P::hide_others(app, None)?,
            &P::show_all(app, None)?,
            &P::separator(app)?,
            &P::quit(app, Some("Esci da Sail"))?,
        ],
    )?;
    let file = Submenu::with_items(app, "Archivio", true, &[&compose, &sync, &P::separator(app)?, &P::close_window(app, None)?])?;
    let edit = Submenu::with_items(
        app,
        "Modifica",
        true,
        &[
            &P::undo(app, None)?,
            &P::redo(app, None)?,
            &P::separator(app)?,
            &P::cut(app, None)?,
            &P::copy(app, None)?,
            &P::paste(app, None)?,
            &P::select_all(app, None)?,
        ],
    )?;
    let window = Submenu::with_items(app, "Finestra", true, &[&P::minimize(app, None)?, &P::maximize(app, None)?, &P::fullscreen(app, None)?])?;
    Menu::with_items(app, &[&app_menu, &file, &edit, &window])
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // `sail --mcp`: server MCP su stdin/stdout, senza finestra (vedi mcp.rs).
    if std::env::args().skip(1).any(|a| a == "--mcp") {
        std::process::exit(mcp::run());
    }
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init());
    // Fotocamera per il QR della passphrase (Impostazioni → Dispositivi).
    #[cfg(mobile)]
    let builder = builder.plugin(tauri_plugin_barcode_scanner::init());
    #[cfg(desktop)]
    let builder = builder
        .plugin(tauri_plugin_updater::Builder::new().build())
        .menu(build_menu)
        .on_menu_event(|app, ev| {
            let id = ev.id().as_ref();
            if ["settings", "compose", "sync"].contains(&id) {
                let _ = tauri::Emitter::emit(app, "menu", id);
            }
        });
    builder
        .setup(|app| {
            let dir = app.path().app_config_dir()?;
            log::init(&dir);
            crate::slog!("--- Sail {} avviato", env!("CARGO_PKG_VERSION"));
            let st: Shared = Arc::new(AppState::new(dir)?);
            app.manage(st.clone());
            features::setup_notifications(app.handle(), st.clone());
            sync::start(app.handle().clone(), st);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            setup_account,
            log_path,
            read_text_file,
            check_update,
            install_update,
            message_action,
            mark_threads_read,
            folder_action,
            update_password,
            google_sign_in,
            remove_account,
            update_account,
            list_folders,
            unread_counts,
            features::list_threads,
            features::search_remote,
            features::pending_senders,
            features::sender_action,
            features::list_senders,
            features::suggest_contacts,
            features::save_draft,
            features::delete_draft,
            features::schedule_send,
            features::list_scheduled,
            features::cancel_scheduled,
            features::unsubscribe,
            features::attachment_data,
            features::print_html,
            features::print_payload,
            features::print_now,
            get_thread,
            thread_action,
            send_message,
            open_attachment,
            save_attachment,
            save_settings,
            mcp_token,
            mcp_command,
            sync_now,
            sync_status,
            clear_cache,
            profile::profile_status,
            profile::profile_probe,
            profile::profile_enable,
            profile::profile_disable,
            profile::profile_passphrase
        ])
        .run(tauri::generate_context!())
        .expect("errore all'avvio di Sail");
}
