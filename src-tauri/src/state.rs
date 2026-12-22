//! Stato condiviso dell'app: account, sessioni IMAP, token, cache e impostazioni.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::db::Db;
use crate::google;
use crate::mail::{self, AccountConfig, Credential, ImapSession};
use crate::settings::Settings;

pub const KEYRING_SERVICE: &str = "sail";
/// Nome dell'unica voce del Portachiavi con tutte le credenziali (JSON email -> segreto).
const VAULT: &str = "credenziali";

/// Ogni account ha due connessioni IMAP: una per la sincronizzazione in background
/// e una per le azioni dell'utente, così l'interfaccia non aspetta la sync.
#[derive(Clone, Copy)]
pub enum Slot {
    Ui,
    Sync,
    /// Precaricamento dei corpi delle mail vicine a quella aperta: non blocca l'interfaccia.
    Prefetch,
}

/// Sessione IMAP e momento dell'ultimo comando andato a buon fine.
type SessionSlot = Arc<Mutex<Option<(ImapSession, Instant)>>>;
/// Una sessione usata da meno di così non viene verificata con NOOP prima dell'uso.
const FRESH: std::time::Duration = std::time::Duration::from_secs(20);

pub struct AppState {
    pub dir: PathBuf,
    pub accounts: Mutex<Vec<AccountConfig>>,
    pub settings: Mutex<Settings>,
    pub db: Mutex<Db>,
    sessions: Mutex<HashMap<String, SessionSlot>>,
    tokens: Mutex<HashMap<String, (String, Instant)>>,
    pub sync_tx: Mutex<Option<Sender<()>>>,
    /// Cartelle aperte dall'utente: si sincronizzano anche se non sono di sistema.
    pub opened: Mutex<HashSet<(String, String)>>,
    /// Ultimo errore di sincronizzazione di ogni account, già spiegato per l'interfaccia.
    pub sync_errors: Mutex<HashMap<String, crate::syncerr::SyncError>>,
    /// Ultima sincronizzazione riuscita di ogni account: (quando, durata in ms).
    pub sync_ok: Mutex<HashMap<String, (i64, u64)>>,
    pub last_sync: Mutex<i64>,
    pub syncing: Mutex<bool>,
    /// Account con il thread IMAP IDLE avviato.
    pub idle_running: Mutex<HashSet<String>>,
    /// Notifica mostrata -> conversazione (account, cartella, thread), per le azioni dalle notifiche.
    pub notified: Mutex<HashMap<i32, (String, String, String)>>,
    /// HTML in attesa di stampa, per la finestra di stampa.
    pub print_html: Mutex<String>,
    /// Credenziali lette dal Portachiavi (una volta sola), vedi `vault`.
    secrets: Mutex<Option<HashMap<String, String>>>,
    /// Stato di ogni cartella all'ultima sync (STATUS): se non cambia, la cartella si salta.
    pub folder_stamps: Mutex<HashMap<(String, String), (String, Instant)>>,
    /// Una sync è stata richiesta mentre ne girava un'altra: l'indicizzazione si ferma.
    pub sync_pending: std::sync::atomic::AtomicBool,
    /// Configurazione condivisa tra i dispositivi (profile.rs): un'operazione alla volta.
    pub profile_lock: Mutex<()>,
    pub profile: Mutex<crate::profile::Runtime>,
    /// settings.json mancante o illeggibile all'avvio: i valori in uso sono quelli predefiniti.
    pub settings_lost: std::sync::atomic::AtomicBool,
}

pub type Shared = Arc<AppState>;

impl AppState {
    pub fn new(dir: PathBuf) -> Result<Self, String> {
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let accounts_path = dir.join("accounts.json");
        let mut accounts: Vec<AccountConfig> = std::fs::read_to_string(&accounts_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        // Migrazione dalla versione con un solo account.
        let legacy = dir.join("account.json");
        let mut migrated = false;
        if accounts.is_empty() {
            if let Some(a) = std::fs::read_to_string(&legacy).ok().and_then(|s| serde_json::from_str(&s).ok()) {
                accounts.push(a);
                migrated = true;
            }
        }
        let settings_readable = std::fs::read_to_string(dir.join("settings.json"))
            .is_ok_and(|s| serde_json::from_str::<Settings>(&s).is_ok());
        let st = AppState {
            settings: Mutex::new(Settings::load(&dir.join("settings.json"))),
            db: Mutex::new(Db::open(&dir.join("cache.sqlite"))?),
            accounts: Mutex::new(accounts),
            sessions: Mutex::new(HashMap::new()),
            tokens: Mutex::new(HashMap::new()),
            sync_tx: Mutex::new(None),
            opened: Mutex::new(HashSet::new()),
            sync_errors: Mutex::new(HashMap::new()),
            sync_ok: Mutex::new(HashMap::new()),
            last_sync: Mutex::new(0),
            syncing: Mutex::new(false),
            idle_running: Mutex::new(HashSet::new()),
            notified: Mutex::new(HashMap::new()),
            print_html: Mutex::new(String::new()),
            secrets: Mutex::new(None),
            folder_stamps: Mutex::new(HashMap::new()),
            sync_pending: std::sync::atomic::AtomicBool::new(false),
            profile_lock: Mutex::new(()),
            profile: Mutex::default(),
            settings_lost: std::sync::atomic::AtomicBool::new(!settings_readable),
            dir,
        };
        // Si riscrive accounts.json solo dopo una migrazione: così un secondo processo
        // (`sail --mcp`) che lo legge mentre l'app lo salva non rischia di svuotarlo.
        if migrated {
            st.save_accounts()?;
            let _ = std::fs::remove_file(legacy);
        }
        Ok(st)
    }

    pub fn save_accounts(&self) -> Result<(), String> {
        let json = serde_json::to_string_pretty(&*self.accounts.lock().unwrap()).map_err(|e| e.to_string())?;
        std::fs::write(self.dir.join("accounts.json"), json).map_err(|e| e.to_string())
    }

    pub fn save_settings(&self) -> Result<(), String> {
        self.settings.lock().unwrap().save(&self.dir.join("settings.json"))
    }

    pub fn account(&self, email: &str) -> Result<AccountConfig, String> {
        self.accounts
            .lock()
            .unwrap()
            .iter()
            .find(|a| a.email == email)
            .cloned()
            .ok_or_else(|| format!("Account {email} non trovato"))
    }

    pub fn upsert_account(&self, mut cfg: AccountConfig) -> Result<AccountConfig, String> {
        const PALETTE: [&str; 8] = ["#2563eb", "#16a34a", "#dc2626", "#9333ea", "#ea580c", "#0891b2", "#db2777", "#65a30d"];
        let mut list = self.accounts.lock().unwrap();
        if let Some(old) = list.iter_mut().find(|a| a.email == cfg.email) {
            if cfg.color.is_none() {
                cfg.color = old.color.clone();
            }
            *old = cfg.clone();
        } else {
            if cfg.color.is_none() {
                cfg.color = Some(PALETTE[list.len() % PALETTE.len()].to_string());
            }
            list.push(cfg.clone());
        }
        drop(list);
        self.save_accounts()?;
        Ok(cfg)
    }

    pub fn forget_account(&self, email: &str) -> Result<(), String> {
        self.accounts.lock().unwrap().retain(|a| a.email != email);
        self.save_accounts()?;
        self.remove_secret(email);
        self.tokens.lock().unwrap().remove(email);
        self.close_sessions(email);
        self.db.lock().unwrap().remove_account(email)
    }

    /// Server o credenziali cambiati: via connessioni, token e ultimo errore.
    pub fn reset_connection(&self, email: &str) {
        self.close_sessions(email);
        self.tokens.lock().unwrap().remove(email);
        self.sync_errors.lock().unwrap().remove(email);
    }

    /// Chiude le connessioni IMAP aperte per un account.
    pub fn close_sessions(&self, email: &str) {
        let mut sessions = self.sessions.lock().unwrap();
        for key in [format!("ui:{email}"), format!("sync:{email}"), format!("prefetch:{email}")] {
            if let Some(slot) = sessions.remove(&key) {
                if let Ok(mut g) = slot.try_lock() {
                    if let Some((mut s, _)) = g.take() {
                        let _ = s.logout();
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------ credenziali

    /// Tutte le credenziali (password per le app e refresh token di Google) stanno in
    /// un'unica voce del Portachiavi, letta una volta all'avvio e tenuta in memoria:
    /// macOS chiede il permesso una volta sola, non per ogni account né a ogni connessione.
    fn vault(&self) -> Result<std::sync::MutexGuard<'_, Option<HashMap<String, String>>>, String> {
        let mut guard = self.secrets.lock().unwrap();
        if guard.is_some() {
            return Ok(guard);
        }
        // Nei test ogni AppState è un dispositivo a sé, senza Portachiavi.
        if cfg!(test) {
            *guard = Some(HashMap::new());
            return Ok(guard);
        }
        let entry = keyring::Entry::new(KEYRING_SERVICE, VAULT).map_err(|e| e.to_string())?;
        let map = match entry.get_password() {
            Ok(json) => serde_json::from_str(&json).unwrap_or_default(),
            Err(keyring::Error::NoEntry) => {
                // Prima volta: si raccolgono le voci separate delle versioni precedenti.
                let mut map = HashMap::new();
                let emails: Vec<String> = self.accounts.lock().unwrap().iter().map(|a| a.email.clone()).collect();
                let mut old = Vec::new();
                for email in emails {
                    for service in [KEYRING_SERVICE] {
                        if let Ok(e) = keyring::Entry::new(service, &email) {
                            if let Ok(p) = e.get_password() {
                                map.entry(email.clone()).or_insert(p);
                                old.push(e);
                            }
                        }
                    }
                }
                if !map.is_empty() {
                    Self::write_vault(&map)?;
                    for e in old {
                        let _ = e.delete_credential();
                    }
                }
                map
            }
            Err(e) => return Err(format!("Accesso al Portachiavi non riuscito: {e}")),
        };
        *guard = Some(map);
        Ok(guard)
    }

    fn write_vault(map: &HashMap<String, String>) -> Result<(), String> {
        if cfg!(test) {
            return Ok(());
        }
        let json = serde_json::to_string(map).map_err(|e| e.to_string())?;
        keyring::Entry::new(KEYRING_SERVICE, VAULT)
            .and_then(|e| e.set_password(&json))
            .map_err(|e| format!("Impossibile salvare le credenziali nel Portachiavi: {e}"))
    }

    pub fn store_secret(&self, email: &str, secret: &str) -> Result<(), String> {
        let mut guard = self.vault()?;
        let map = guard.as_mut().unwrap();
        map.insert(email.to_string(), secret.to_string());
        Self::write_vault(map)?;
        crate::slog!("Portachiavi: credenziali di {email} salvate ({} account nella voce unica)", map.len());
        Ok(())
    }

    /// Una credenziale, se c'è. Errore solo se il Portachiavi non risponde.
    pub fn secret(&self, name: &str) -> Result<Option<String>, String> {
        Ok(self.vault()?.as_ref().and_then(|m| m.get(name).cloned()))
    }

    pub fn remove_secret(&self, email: &str) {
        if let Ok(mut guard) = self.vault() {
            let map = guard.as_mut().unwrap();
            if map.remove(email).is_some() {
                let _ = Self::write_vault(map);
            }
        }
    }

    fn stored_secret(&self, email: &str) -> Result<String, String> {
        let mut guard = self.vault()?;
        let map = guard.as_mut().unwrap();
        if let Some(p) = map.get(email) {
            return Ok(p.clone());
        }
        // Voce rimasta fuori dalla migrazione (es. accesso negato in quel momento):
        // si recupera dalla voce separata e si sposta nella voce unica.
        for service in [KEYRING_SERVICE] {
            if let Ok(e) = keyring::Entry::new(service, email) {
                if let Ok(p) = e.get_password() {
                    crate::slog!("Portachiavi: credenziali di {email} recuperate dalla voce separata");
                    map.insert(email.to_string(), p.clone());
                    if Self::write_vault(map).is_ok() {
                        let _ = e.delete_credential();
                    }
                    return Ok(p);
                }
            }
        }
        crate::slog!("Portachiavi: credenziali di {email} non trovate");
        Err(format!("Credenziali di {email} non trovate nel Portachiavi: aggiornale in Impostazioni → Account"))
    }

    pub fn set_token(&self, email: &str, token: String, exp: Instant) {
        self.tokens.lock().unwrap().insert(email.to_string(), (token, exp));
    }

    pub fn credential(&self, cfg: &AccountConfig) -> Result<Credential, String> {
        if cfg.auth != "google" {
            return Ok(Credential::Password(self.stored_secret(&cfg.email)?));
        }
        if let Some((t, exp)) = self.tokens.lock().unwrap().get(&cfg.email) {
            if Instant::now() < *exp {
                return Ok(Credential::Bearer(t.clone()));
            }
        }
        let t = google::refresh(
            cfg.oauth_client_id.as_deref().unwrap_or_default(),
            cfg.oauth_client_secret.as_deref().unwrap_or_default(),
            &self.stored_secret(&cfg.email)?,
        )?;
        self.set_token(&cfg.email, t.access_token.clone(), t.expires_at);
        Ok(Credential::Bearer(t.access_token))
    }

    // ------------------------------------------------------------ sessioni

    pub fn put_session(&self, email: &str, slot: Slot, s: ImapSession) {
        *self.slot(email, slot).lock().unwrap() = Some((s, Instant::now()));
    }

    fn slot(&self, email: &str, slot: Slot) -> SessionSlot {
        let key = match slot {
            Slot::Ui => format!("ui:{email}"),
            Slot::Sync => format!("sync:{email}"),
            Slot::Prefetch => format!("prefetch:{email}"),
        };
        self.sessions.lock().unwrap().entry(key).or_default().clone()
    }

    /// Esegue `f` con una sessione IMAP valida, riconnettendosi se quella in cache è caduta.
    /// Una sessione usata da poco si usa subito, senza il NOOP di verifica (un giro di rete
    /// in meno a ogni clic); se poi risulta caduta si riconnette e si riprova una volta.
    pub fn with_session<T>(
        &self,
        email: &str,
        slot: Slot,
        mut f: impl FnMut(&mut ImapSession) -> Result<T, String>,
    ) -> Result<T, String> {
        let slot_kind = slot;
        let slot = match slot {
            // Il precaricamento non apre una connessione sua (iCloud rifiuta gli accessi
            // in più): usa quella dell'interfaccia solo se è libera, altrimenti rinuncia.
            Slot::Prefetch => {
                let s = self.slot(email, Slot::Ui);
                let guard = s.try_lock().map_err(|_| "connessione occupata".to_string())?;
                return self.run_session(email, guard, f);
            }
            other => self.slot(email, other),
        };
        let guard = slot.lock().unwrap();
        let result = self.run_session(email, guard, &mut f);
        // Se il server rifiuta un nuovo accesso (iCloud lo fa con le connessioni
        // in più), si riducono le connessioni e il comando passa su quella già aperta della sync.
        if let (Slot::Ui, Err(e)) = (slot_kind, &result) {
            if e.to_lowercase().contains("authentication failed") {
                crate::slog!("IMAP {email}: accesso rifiutato per l'interfaccia, uso la connessione della sync");
                let sync = self.slot(email, Slot::Sync);
                let mut g = sync.lock().unwrap();
                if let Some((s, t)) = g.as_mut() {
                    let r = f(s);
                    if r.is_ok() {
                        *t = Instant::now();
                    }
                    return r;
                }
            }
        }
        result
    }

    fn run_session<T>(
        &self,
        email: &str,
        mut guard: std::sync::MutexGuard<'_, Option<(ImapSession, Instant)>>,
        mut f: impl FnMut(&mut ImapSession) -> Result<T, String>,
    ) -> Result<T, String> {
        let cfg = self.account(email)?;
        let fresh = guard.as_ref().map(|(_, t)| t.elapsed() < FRESH).unwrap_or(false);
        let alive = fresh || guard.as_mut().map(|(s, _)| s.noop().is_ok()).unwrap_or(false);
        if !alive {
            if guard.is_some() {
                crate::slog!("IMAP {email}: connessione caduta, riconnessione");
            }
            *guard = Some((mail::connect_retry(&cfg, &self.credential(&cfg)?)?, Instant::now()));
        }
        let mut result = f(&mut guard.as_mut().unwrap().0);
        if let Err(e) = &result {
            crate::slog!("IMAP {email}: comando non riuscito: {e}");
        }
        if result.is_err() {
            // Una sessione in stato incerto si butta: la prossima chiamata riconnette.
            if guard.as_mut().map(|(s, _)| s.noop().is_err()).unwrap_or(true) {
                *guard = None;
                if fresh {
                    // Non era stata verificata: era caduta, si riprova con una connessione nuova.
                    let mut s = mail::connect_retry(&cfg, &self.credential(&cfg)?)?;
                    result = f(&mut s);
                    *guard = Some((s, Instant::now()));
                }
            }
        }
        if result.is_ok() {
            if let Some((_, t)) = guard.as_mut() {
                *t = Instant::now();
            }
        }
        result
    }

    pub fn request_sync(&self) {
        self.sync_pending.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(tx) = self.sync_tx.lock().unwrap().as_ref() {
            let _ = tx.send(());
        }
    }
}
