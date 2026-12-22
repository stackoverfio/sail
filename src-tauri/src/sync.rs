//! Sincronizzazione in background: scarica le novità da ogni account nella cache
//! locale, allinea letti/contrassegnati/eliminati e manda le notifiche.

use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_notification::NotificationExt;

use crate::mail::{self, Header, ImapSession};
use crate::state::{AppState, Shared, Slot};
use crate::syncerr::{self, Failure};

/// Corpi scaricati in background a ogni giro, per la ricerca nel testo.
const INDEX_PER_RUN: usize = 60;
/// Corpi chiesti al server con un solo comando.
const INDEX_BATCH: usize = 15;
/// Server senza CONDSTORE: i flag (letto, contrassegnato) si ricontrollano comunque ogni tanto.
const FLAGS_MAX_AGE: Duration = Duration::from_secs(120);

const ALWAYS_SYNC: [&str; 4] = ["inbox", "sent", "drafts", "flagged"];
const NEVER_BY_DEFAULT: [&str; 3] = ["all", "trash", "junk"];

pub fn start(app: AppHandle, st: Shared) {
    let (tx, rx) = channel::<()>();
    *st.sync_tx.lock().unwrap() = Some(tx);
    std::thread::spawn(move || loop {
        crate::idle::ensure(&st);
        run_once(&app, &st);
        let interval = st.settings.lock().unwrap().sync_interval_seconds.max(15);
        match rx.recv_timeout(Duration::from_secs(interval)) {
            Ok(()) => while rx.try_recv().is_ok() {},
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    });
}

fn run_once(app: &AppHandle, st: &AppState) {
    st.sync_pending.store(false, Ordering::Relaxed);
    *st.syncing.lock().unwrap() = true;
    let _ = app.emit("sync-state", true);
    // Prima gli invii programmati arrivati all'ora giusta.
    crate::features::send_due(st);
    let accounts: Vec<String> = st.accounts.lock().unwrap().iter().map(|a| a.email.clone()).collect();
    // Gli account si sincronizzano in parallelo: ognuno ha la sua connessione.
    let new_mail: Vec<(String, Header)> = std::thread::scope(|scope| {
        let jobs: Vec<_> = accounts
            .iter()
            .map(|email| {
                scope.spawn(move || {
                    let t = Instant::now();
                    let res = sync_account(st, email);
                    let _ = app.emit("mail-updated", email);
                    (email, res, t.elapsed())
                })
            })
            .collect();
        let mut out = Vec::new();
        for job in jobs {
            let Ok((email, res, took)) = job.join() else { continue };
            let ms = took.as_millis() as u64;
            let Done { fresh, synced, skipped, failed } = match res {
                Ok(done) => done,
                Err(f) => Done { fresh: vec![], synced: 0, skipped: 0, failed: Some(f) },
            };
            if failed.is_none() || synced > 0 {
                crate::slog!("SYNC {email}: {synced} cartelle aggiornate, {skipped} invariate, {} nuovi, {ms} ms", fresh.len());
            }
            match failed {
                None => {
                    st.sync_errors.lock().unwrap().remove(email);
                    st.sync_ok.lock().unwrap().insert(email.clone(), (now(), ms));
                }
                Some(f) => record_error(st, email, f, ms),
            }
            out.extend(fresh.into_iter().map(|h| (email.clone(), h)));
        }
        out
    });
    // Configurazione dagli altri dispositivi: se è cambiato qualcosa l'interfaccia si
    // aggiorna e si rifà subito un giro, che comprende gli eventuali account nuovi.
    if crate::profile::sync(st) {
        let _ = app.emit("profile-changed", ());
        st.request_sync();
    }
    *st.last_sync.lock().unwrap() = now();
    *st.syncing.lock().unwrap() = false;
    let _ = app.emit("sync-state", false);
    notify(app, st, new_mail);
    wake_snoozed(app, st);
    check_followups(app, st);
    update_badge(app, st);
    index_bodies(st);
}

/// Posticipate scadute: tornano in Posta in arrivo come non lette, con una notifica.
fn wake_snoozed(app: &AppHandle, st: &AppState) {
    let due = st.db.lock().unwrap().take_due_snoozes().unwrap_or_default();
    for (account, thread, folder) in &due {
        let _ = crate::do_thread_action(st, account, folder, thread, "unread");
        crate::features::notify_message(app, st, account, folder, thread, "Promemoria", "Una conversazione posticipata è tornata in Posta in arrivo");
    }
    if !due.is_empty() {
        let _ = app.emit("mail-updated", "");
    }
}

/// Follow-up: nessuna risposta entro la data scelta -> la conversazione viene fissata e notificata.
fn check_followups(app: &AppHandle, st: &AppState) {
    let due = st.db.lock().unwrap().take_due_followups().unwrap_or_default();
    for (account, mid, subject, answered) in due {
        if answered {
            continue;
        }
        let found = st.db.lock().unwrap().thread_of_message(&account, &mid);
        if let Some((folder, thread)) = &found {
            let _ = crate::do_thread_action(st, &account, folder, thread, "pin");
        }
        let (folder, thread) = found.unwrap_or_default();
        crate::features::notify_message(app, st, &account, &folder, &thread, "Nessuna risposta", &format!("Nessuno ha ancora risposto a \"{subject}\""));
    }
}

/// Scarica in background alcuni corpi di Posta in arrivo e Inviati, per cercare nel testo.
/// Usa la connessione della sync, a gruppi, e si interrompe se serve una nuova sync.
fn index_bodies(st: &AppState) {
    let t = Instant::now();
    let mut done = 0;
    let accounts: Vec<String> = st.accounts.lock().unwrap().iter().map(|a| a.email.clone()).collect();
    'outer: for a in accounts {
        for role in ["inbox", "sent"] {
            let Some(folder) = st.db.lock().unwrap().folder_for_role(&a, role) else { continue };
            let uids = st.db.lock().unwrap().missing_texts(&a, &folder, INDEX_PER_RUN).unwrap_or_default();
            for chunk in uids.chunks(INDEX_BATCH) {
                if st.sync_pending.load(Ordering::Relaxed) {
                    break 'outer;
                }
                let Ok(got) = st.with_session(&a, Slot::Sync, |s| mail::fetch_raw_many(s, &folder, chunk)) else { continue 'outer };
                let db = st.db.lock().unwrap();
                for &uid in chunk {
                    match got.iter().find(|(u, _)| *u == uid) {
                        Some((_, raw)) => {
                            let _ = db.store_body(&a, &folder, uid, raw);
                            let _ = db.store_text(&a, &folder, uid, &mail::plain_text(raw));
                        }
                        // Messaggio sparito dal server: si segna come indicizzato vuoto.
                        None => {
                            let _ = db.store_text(&a, &folder, uid, "");
                        }
                    }
                }
                done += chunk.len();
            }
        }
    }
    if done > 0 {
        crate::slog!("INDICE: {done} messaggi in {} ms", t.elapsed().as_millis());
    }
}

fn now() -> i64 {
    crate::db::now()
}

/// Registra l'errore di un account già classificato, nel log e per l'interfaccia.
fn record_error(st: &AppState, email: &str, f: Failure, took_ms: u64) {
    let host = st.account(email).map(|a| a.imap_host).unwrap_or_default();
    let mut errors = st.sync_errors.lock().unwrap();
    let e = syncerr::build(email, &host, f, took_ms, now(), errors.get(email));
    let place = e.folder.as_ref().map(|f| format!(" cartella \"{f}\"")).unwrap_or_default();
    crate::slog!(
        "SYNC {email} ERRORE [{}] {}{place}: {} ({took_ms} ms, tentativo {} di fila)",
        syncerr::short(e.kind),
        e.stage,
        e.detail,
        e.count
    );
    errors.insert(email.to_string(), e);
}

/// Esito della sincronizzazione di un account.
pub struct Done {
    /// Messaggi nuovi e non letti arrivati in Posta in arrivo.
    pub fresh: Vec<Header>,
    /// Cartelle aggiornate e cartelle saltate perché invariate.
    pub synced: usize,
    pub skipped: usize,
    /// Una cartella non è andata (le altre sì).
    pub failed: Option<Failure>,
}

/// Sincronizza un account. Se una cartella non c'è più si prosegue con le altre;
/// un errore di accesso o di connessione invece interrompe l'account.
pub fn sync_account(st: &AppState, email: &str) -> Result<Done, Failure> {
    let (folders, condstore) = st
        .with_session(email, Slot::Sync, |s| {
            let caps = s.capabilities().map(|c| c.has_str("CONDSTORE")).unwrap_or(false);
            Ok((mail::list_folders(s, email)?, caps))
        })
        .map_err(|e| {
            // L'errore arriva dalla connessione e dall'accesso, oppure dal comando LIST.
            use syncerr::Kind::*;
            let stage = match syncerr::classify(&e) {
                Google | Auth | Credentials | Dns | Certificate | Network | Timeout => "connessione",
                _ => "elenco cartelle",
            };
            Failure::new(stage, None, e)
        })?;
    st.db.lock().unwrap().replace_folders(email, &folders).map_err(|e| Failure::new("cache", None, e))?;
    let (mut synced, mut skipped) = (0, 0);
    let mut failed = None;

    let (initial, all) = {
        let s = st.settings.lock().unwrap();
        (s.initial_sync_count.max(20), s.sync_all_folders)
    };
    let opened = st.opened.lock().unwrap().clone();
    let mut fresh = Vec::new();
    for f in &folders {
        let wanted = ALWAYS_SYNC.contains(&f.role.as_str())
            || opened.contains(&(email.to_string(), f.name.clone()))
            || (all && !NEVER_BY_DEFAULT.contains(&f.role.as_str()));
        if !wanted {
            continue;
        }
        // Cartella invariata dall'ultima volta (stesso STATUS): niente da scaricare.
        let key = (email.to_string(), f.name.clone());
        let stamp = st.with_session(email, Slot::Sync, |s| mail::folder_stamp(s, &f.name, condstore)).ok();
        if let (Some(stamp), Some((old, at))) = (&stamp, st.folder_stamps.lock().unwrap().get(&key)) {
            if stamp == old && (condstore || at.elapsed() < FLAGS_MAX_AGE) {
                skipped += 1;
                continue;
            }
        }
        let (new, first) = match st.with_session(email, Slot::Sync, |s| sync_folder(s, st, email, &f.name, initial)) {
            Ok(r) => r,
            Err(e) => {
                let fail = Failure::new("cartella", Some(&f.name), e);
                if syncerr::classify(&fail.msg) == syncerr::Kind::Folder {
                    failed.get_or_insert(fail);
                    continue;
                }
                return Err(fail);
            }
        };
        synced += 1;
        if let Some(stamp) = stamp {
            st.folder_stamps.lock().unwrap().insert(key, (stamp, Instant::now()));
        }
        if f.role == "inbox" && !first {
            fresh.extend(screen_inbox(st, email, &f.name, new));
        }
    }
    Ok(Done { fresh, synced, skipped, failed })
}

/// Sincronizza subito una sola cartella (aperta per la prima volta), senza aspettare il giro completo.
pub fn sync_one(app: &AppHandle, st: &AppState, email: &str, folder: &str) {
    let initial = st.settings.lock().unwrap().initial_sync_count.max(20);
    let t = Instant::now();
    match st.with_session(email, Slot::Sync, |s| sync_folder(s, st, email, folder, initial)) {
        Ok((new, _)) => crate::slog!("SYNC {email}/{folder}: {} messaggi in {} ms", new.len(), t.elapsed().as_millis()),
        Err(e) => crate::slog!("SYNC {email}/{folder} ERRORE: {e}"),
    }
    let _ = app.emit("mail-updated", email);
}

/// Nuovi messaggi in Posta in arrivo: mittenti bloccati nel Cestino, conversazioni
/// silenziate segnate come lette. Restituisce quelli da notificare.
fn screen_inbox(st: &AppState, email: &str, inbox: &str, new: Vec<Header>) -> Vec<Header> {
    let (senders, muted) = {
        let db = st.db.lock().unwrap();
        (db.sender_map().unwrap_or_default(), db.muted_set().unwrap_or_default())
    };
    let mut out = Vec::new();
    let mut blocked = Vec::new();
    let mut silence = Vec::new();
    for h in new {
        let from = h.from_email.to_lowercase();
        if senders.get(&from).map(|s| s == "blocked").unwrap_or(false) {
            blocked.push(h.uid);
        } else if muted.contains(&(email.to_string(), h.thread_id.clone())) {
            silence.push(h.uid);
        } else if !h.seen {
            out.push(h);
        }
    }
    let join = |v: &[u32]| v.iter().map(|u| u.to_string()).collect::<Vec<_>>().join(",");
    if !blocked.is_empty() {
        let trash = st.db.lock().unwrap().folder_for_role(email, "trash");
        if let Some(trash) = trash {
            if st.with_session(email, Slot::Sync, |s| mail::move_messages(s, inbox, &join(&blocked), &trash)).is_ok() {
                let _ = st.db.lock().unwrap().remove_local(email, inbox, &blocked);
            }
        }
    }
    if !silence.is_empty() && st.with_session(email, Slot::Sync, |s| mail::store_flag(s, inbox, &join(&silence), "\\Seen", true)).is_ok() {
        let _ = st.db.lock().unwrap().set_flags_local(email, inbox, &silence, "seen", true);
    }
    out
}

/// Sincronizza una cartella. Restituisce (messaggi nuovi, era il primo scaricamento).
fn sync_folder(s: &mut ImapSession, st: &AppState, email: &str, folder: &str, initial: u32) -> Result<(Vec<Header>, bool), String> {
    let mb = s.examine(folder).map_err(|e| e.to_string())?;
    let uidvalidity = mb.uid_validity.unwrap_or(0);
    {
        let mut db = st.db.lock().unwrap();
        if db.uidvalidity(email, folder) != uidvalidity {
            db.reset_folder(email, folder, uidvalidity)?;
        }
    }
    let (min, max) = st.db.lock().unwrap().uid_bounds(email, folder);
    let first = max == 0;
    let new: Vec<Header> = if first {
        if mb.exists == 0 {
            vec![]
        } else {
            let start = mb.exists.saturating_sub(initial) + 1;
            mail::fetch_headers_seq(s, folder, &format!("{start}:*"))?
        }
    } else {
        // "N:*" restituisce sempre almeno l'ultimo messaggio: si tengono solo gli UID davvero nuovi.
        mail::fetch_headers_uid(s, folder, &format!("{}:*", max + 1))?
            .into_iter()
            .filter(|h| h.uid > max)
            .collect()
    };
    if !new.is_empty() {
        st.db.lock().unwrap().insert_headers(email, folder, &new)?;
    }
    if min > 0 {
        let flags = mail::fetch_flags(s, min)?;
        st.db.lock().unwrap().apply_flags(email, folder, min, &flags)?;
    }
    Ok((new, first))
}

fn notify(app: &AppHandle, st: &AppState, mut items: Vec<(String, Header)>) {
    let (enabled, people_only, smart, gatekeeper) = {
        let s = st.settings.lock().unwrap();
        (s.notifications, s.notify_people_only, s.smart_inbox, s.gatekeeper)
    };
    if !enabled {
        return;
    }
    let senders = st.db.lock().unwrap().sender_map().unwrap_or_default();
    let status = |h: &Header| senders.get(&h.from_email.to_lowercase()).cloned().unwrap_or_default();
    // I mittenti prioritari si notificano sempre; quelli in attesa del Gatekeeper mai.
    items.retain(|(_, h)| {
        let s = status(h);
        if s == "priority" {
            return true;
        }
        if gatekeeper && s.is_empty() && h.category == "people" {
            return false;
        }
        !(people_only && smart) || h.category == "people"
    });
    items.sort_by(|a, b| b.1.date.cmp(&a.1.date));
    if items.len() > 4 {
        let _ = app
            .notification()
            .builder()
            .title("Sail")
            .body(format!("{} nuovi messaggi", items.len()))
            .show();
        return;
    }
    let inbox_of = |a: &str| st.db.lock().unwrap().folder_for_role(a, "inbox").unwrap_or_else(|| "INBOX".into());
    for (account, h) in items {
        let from = if h.from_name.is_empty() { h.from_email.clone() } else { h.from_name.clone() };
        let title = if status(&h) == "priority" { format!("★ {from}") } else { from };
        crate::features::notify_message(app, st, &account, &inbox_of(&account), &h.thread_id, &title, &h.subject);
    }
}

fn update_badge(app: &AppHandle, st: &AppState) {
    let enabled = st.settings.lock().unwrap().badge_count;
    let count: u32 = if enabled {
        let db = st.db.lock().unwrap();
        let accounts: Vec<String> = st.accounts.lock().unwrap().iter().map(|a| a.email.clone()).collect();
        let counts = db.unread_counts().unwrap_or_default();
        accounts
            .iter()
            .filter_map(|a| db.folder_for_role(a, "inbox").map(|f| (a.clone(), f)))
            .map(|(a, f)| counts.iter().filter(|(ca, cf, _)| *ca == a && *cf == f).map(|c| c.2).sum::<u32>())
            .sum()
    } else {
        0
    };
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.set_badge_count(if count > 0 { Some(count as i64) } else { None });
    }
}
