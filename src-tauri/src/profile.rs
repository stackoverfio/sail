//! Configurazione condivisa tra i dispositivi, senza server: un file cifrato in una
//! cartella dedicata della casella principale (`FOLDER`), invisibile nell'interfaccia.
//!
//! Il contenuto è una mappa chiave -> (valore, istante dell'ultima modifica). Per ogni
//! chiave vince la modifica più recente, e le eliminazioni restano come segnaposto: così
//! due dispositivi che scrivono insieme non si cancellano le modifiche a vicenda, e un
//! file vecchio rimesso nella casella non annulla quelle più nuove.
//!
//! La chiave deriva da una passphrase casuale (115 bit) generata da Sail, conservata nel
//! Portachiavi. Chi entra nella casella vede solo un blocco XChaCha20-Poly1305.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use mail_parser::{MessageParser, MimeHeaders};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::mail::{self, AccountConfig, ImapSession};
use crate::settings::{Settings, Signature, SmartFolder, Template};
use crate::state::{AppState, Shared, Slot};

/// Cartella IMAP che contiene il file cifrato.
pub const FOLDER: &str = "Sail Sync";
/// Intestazione dei messaggi che contengono la configurazione.
pub const HEADER: &str = "X-Sail-Profile";
/// Voce delle credenziali con la passphrase (non è un indirizzo, quindi non si confonde con un account).
const SECRET: &str = "sail:profilo";
const MAGIC: &[u8; 8] = b"SAILPRF1";
/// magic + data di creazione della chiave + salt + nonce.
const HEAD: usize = 8 + 8 + 16 + 24;
const DAY_MS: i64 = 24 * 3600 * 1000;
/// Dopo questo tempo le eliminazioni si dimenticano.
const TOMBSTONE_MS: i64 = 180 * DAY_MS;

/// Impostazioni che restano su ogni dispositivo: accesso MCP e misure legate allo schermo.
const LOCAL_SETTINGS: [&str; 6] = ["mcp_enabled", "mcp_write", "mcp_excluded", "mcp_token", "font_size", "density"];
/// Elenchi delle impostazioni sincronizzati voce per voce (tutte hanno un `id`).
const LISTS: [&str; 3] = ["signatures", "templates", "smart_folders"];

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

// ---------------------------------------------------------------- errori e stato

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct ProfileError {
    /// passphrase | version | exists | missing | other
    pub kind: &'static str,
    pub message: String,
}

impl From<String> for ProfileError {
    fn from(message: String) -> Self {
        ProfileError { kind: "other", message }
    }
}

fn fail<T>(kind: &'static str, message: &str) -> Result<T, ProfileError> {
    Err(ProfileError { kind, message: message.into() })
}

const E_CHANGED: &str = "La passphrase è stata cambiata su un altro dispositivo: inserisci quella nuova";
const E_WRONG: &str = "Passphrase errata per questa casella";
const E_VERSION: &str = "La configurazione è stata scritta da una versione più recente di Sail: aggiorna l'app su questo dispositivo";

#[derive(Default)]
pub struct Runtime {
    /// STATUS della cartella all'ultimo giro completo: se non cambia, non si scarica nulla.
    stamp: Option<String>,
    error: Option<ProfileError>,
    last_ok: i64,
}

/// profile.json: dice che la sincronizzazione è attiva. Niente segreti.
#[derive(Serialize, Deserialize, Clone, Debug)]
struct Config {
    primary: String,
    /// Creazione della chiave in uso (ms): tra due chiavi vale la più recente.
    generation: u64,
}

fn config_path(st: &AppState) -> PathBuf {
    st.dir.join("profile.json")
}

/// Ultimo stato noto della configurazione, cifrato con la stessa chiave.
fn state_path(st: &AppState) -> PathBuf {
    st.dir.join("profile.bin")
}

fn read_config(st: &AppState) -> Option<Config> {
    serde_json::from_slice(&std::fs::read(config_path(st)).ok()?).ok()
}

/// Scrive su un file temporaneo e poi rinomina, per non lasciare mai un file a metà.
fn write_atomic(path: &std::path::Path, data: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data).and_then(|_| std::fs::rename(&tmp, path)).map_err(|e| e.to_string())
}

fn write_config(st: &AppState, cfg: &Config) -> Result<(), String> {
    write_atomic(&config_path(st), &serde_json::to_vec_pretty(cfg).map_err(|e| e.to_string())?)
}

// ---------------------------------------------------------------- passphrase e cifratura

/// Base32 di Crockford: niente I, L, O, U, che si confondono con altri caratteri.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const PASS_LEN: usize = 24;

fn check_char(body: &str) -> char {
    ALPHABET[(Sha256::digest(body.as_bytes())[0] % 32) as usize] as char
}

fn new_passphrase() -> Result<String, String> {
    let mut b = [0u8; PASS_LEN - 1];
    getrandom::getrandom(&mut b).map_err(|e| e.to_string())?;
    let mut s: String = b.iter().map(|x| ALPHABET[(x % 32) as usize] as char).collect();
    s.push(check_char(&s));
    Ok(s)
}

/// Accetta minuscole, spazi e trattini, e corregge O/0 e I/L/1. L'ultimo carattere è di
/// controllo: un errore di battitura si riconosce senza interrogare il server.
fn parse_passphrase(input: &str) -> Result<String, ProfileError> {
    let s: String = input
        .to_uppercase()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| match c {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        })
        .collect();
    let valid = s.len() == PASS_LEN && s.bytes().all(|b| ALPHABET.contains(&b)) && s.ends_with(check_char(&s[..PASS_LEN - 1]));
    if !valid {
        return fail("passphrase", "La passphrase non è completa o contiene un errore di battitura");
    }
    Ok(s)
}

fn pretty(pass: &str) -> String {
    pass.as_bytes().chunks(4).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join("-")
}

/// La passphrase è già casuale (115 bit), quindi basta HKDF: non serve una derivazione lenta.
fn cipher(pass: &str, salt: &[u8]) -> XChaCha20Poly1305 {
    let mut key = [0u8; 32];
    hkdf::Hkdf::<Sha256>::new(Some(salt), pass.as_bytes()).expand(b"sail profile v1", &mut key).expect("lunghezza valida");
    XChaCha20Poly1305::new(&key.into())
}

fn seal(pass: &str, generation: u64, map: &Map) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(HEAD);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&generation.to_be_bytes());
    let mut random = [0u8; 40];
    getrandom::getrandom(&mut random).map_err(|e| e.to_string())?;
    out.extend_from_slice(&random);
    let plain = serde_json::to_vec(map).map_err(|e| e.to_string())?;
    let sealed = cipher(pass, &out[16..32])
        .encrypt(XNonce::from_slice(&out[32..HEAD]), Payload { msg: &plain, aad: &out })
        .map_err(|_| "Cifratura non riuscita".to_string())?;
    out.extend_from_slice(&sealed);
    Ok(out)
}

fn open(pass: &str, blob: &[u8]) -> Option<Map> {
    let head = blob.get(..HEAD)?;
    let plain = cipher(pass, &head[16..32])
        .decrypt(XNonce::from_slice(&head[32..]), Payload { msg: &blob[HEAD..], aad: head })
        .ok()?;
    serde_json::from_slice(&plain).ok()
}

fn generation_of(blob: &[u8]) -> u64 {
    blob.get(8..16).and_then(|b| b.try_into().ok()).map(u64::from_be_bytes).unwrap_or(0)
}

// ---------------------------------------------------------------- mappa delle modifiche

/// `v` assente = voce eliminata.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Entry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    v: Option<Value>,
    t: i64,
}

type Map = BTreeMap<String, Entry>;
type Local = BTreeMap<String, Value>;

/// Per ogni chiave vince la modifica più recente (a parità, un ordine fisso: il risultato
/// è lo stesso su tutti i dispositivi, in qualunque ordine arrivino i file).
fn merge(into: &mut Map, other: Map) {
    let rank = |e: &Entry| (e.t, e.v.as_ref().map(|v| v.to_string()));
    for (k, e) in other {
        match into.get(&k) {
            Some(mine) if rank(mine) >= rank(&e) => {}
            _ => {
                into.insert(k, e);
            }
        }
    }
}

#[derive(Serialize, Deserialize, Clone)]
struct AccountEntry {
    config: AccountConfig,
    /// Password per le app oppure refresh token di Google.
    secret: String,
}

#[derive(Serialize, Deserialize)]
struct Snooze {
    folder: String,
    until: i64,
}

fn retype<T: Serialize + serde::de::DeserializeOwned>(v: &Value) -> Option<Value> {
    serde_json::to_value(serde_json::from_value::<T>(v.clone()).ok()?).ok()
}

/// Il valore come lo salverebbe questa versione di Sail. `None` se non lo conosce (voce di
/// una versione più recente): in quel caso resta nella mappa così com'è, senza toccarla.
fn normalize(key: &str, v: &Value) -> Option<Value> {
    let (group, name) = key.split_once('/')?;
    match group {
        "account" => retype::<AccountEntry>(v),
        "signatures" => retype::<Signature>(v),
        "templates" => retype::<Template>(v),
        "smart_folders" => retype::<SmartFolder>(v),
        "snoozed" => retype::<Snooze>(v),
        "senders" => v.is_string().then(|| v.clone()),
        "muted" => v.is_boolean().then(|| v.clone()),
        "setting" if !LOCAL_SETTINGS.contains(&name) && !LISTS.contains(&name) => {
            let mut all = serde_json::to_value(Settings::default()).ok()?;
            *all.get_mut(name)? = v.clone();
            retype::<Settings>(&all)?.get(name).cloned()
        }
        _ => None,
    }
}

/// Chiave composta (account, conversazione).
fn pair(group: &str, account: &str, thread: &str) -> String {
    format!("{group}/{}", json!([account, thread]))
}

fn unpair(name: &str) -> Option<(String, String)> {
    serde_json::from_str(name).ok()
}

fn in_settings(key: &str) -> bool {
    key.split_once('/').is_some_and(|(g, _)| g == "setting" || LISTS.contains(&g))
}

fn in_db(key: &str) -> bool {
    key.split_once('/').is_some_and(|(g, _)| ["senders", "muted", "snoozed"].contains(&g))
}

/// Configurazione di questo dispositivo, nelle stesse chiavi della mappa.
fn collect(st: &AppState) -> Result<Local, String> {
    let mut out = Local::new();
    let accounts = st.accounts.lock().unwrap().clone();
    for (i, a) in accounts.into_iter().enumerate() {
        // Senza credenziali l'account non si invia: le riprenderà dalla configurazione salvata.
        let Some(secret) = st.secret(&a.email)?.filter(|s| !s.is_empty()) else { continue };
        let key = format!("account/{}", a.email);
        let mut v = serde_json::to_value(AccountEntry { config: a, secret }).map_err(|e| e.to_string())?;
        // Solo per ripristinare gli account nello stesso ordine.
        v["pos"] = json!(i);
        out.insert(key, v);
    }
    if let Value::Object(all) = serde_json::to_value(&*st.settings.lock().unwrap()).map_err(|e| e.to_string())? {
        for (name, v) in all {
            if LISTS.contains(&name.as_str()) {
                for item in v.as_array().into_iter().flatten() {
                    if let Some(id) = item["id"].as_str() {
                        out.insert(format!("{name}/{id}"), item.clone());
                    }
                }
            } else if !LOCAL_SETTINGS.contains(&name.as_str()) {
                out.insert(format!("setting/{name}"), v);
            }
        }
    }
    let db = st.db.lock().unwrap();
    out.extend(db.sender_map()?.into_iter().map(|(e, s)| (format!("senders/{e}"), json!(s))));
    out.extend(db.muted_set()?.into_iter().map(|(a, t)| (pair("muted", &a, &t), json!(true))));
    out.extend(db.snoozes()?.into_iter().map(|(a, t, folder, until)| (pair("snoozed", &a, &t), json!(Snooze { folder, until }))));
    Ok(out)
}

/// Uguali per questa versione di Sail (ignora i campi che non conosce).
fn same(key: &str, a: &Value, b: &Value) -> bool {
    normalize(key, a) == normalize(key, b)
}

/// Riporta nella mappa le modifiche fatte su questo dispositivo dall'ultimo giro.
fn stamp_changes(map: &mut Map, local: &Local, now: i64, trusted: impl Fn(&str) -> bool) -> bool {
    let mut changed = false;
    for (k, v) in local {
        let old = map.get(k);
        if !trusted(k) || old.and_then(|e| e.v.as_ref()).is_some_and(|o| same(k, o, v)) {
            continue;
        }
        let mut v = v.clone();
        // I campi aggiunti da versioni più recenti di Sail si conservano.
        if let (Some(Value::Object(o)), Value::Object(n)) = (old.and_then(|e| e.v.as_ref()), &mut v) {
            for (name, x) in o {
                if name == "pos" || !n.contains_key(name) {
                    n.insert(name.clone(), x.clone());
                }
            }
        }
        let t = now.max(old.map(|e| e.t + 1).unwrap_or(0));
        map.insert(k.clone(), Entry { v: Some(v), t });
        changed = true;
    }
    for (k, e) in map.iter_mut() {
        // Un account mancante NON è un'eliminazione: quelle passano da `remove_account`.
        // Così un accounts.json rovinato non svuota gli altri dispositivi.
        let deletable = in_db(k) || k.split_once('/').is_some_and(|(g, _)| LISTS.contains(&g));
        let known = e.v.as_ref().is_some_and(|v| normalize(k, v).is_some());
        if deletable && known && trusted(k) && !local.contains_key(k) {
            *e = Entry { v: None, t: now.max(e.t + 1) };
            changed = true;
        }
    }
    changed
}

/// Primo collegamento a una configurazione esistente: vince quella salvata, ma per gli
/// account già presenti qui restano server e credenziali di questo dispositivo, che funzionano.
fn join(local: &Local, remote: &Map) -> Map {
    let mut map = Map::new();
    for (k, v) in local {
        let theirs = remote.get(k);
        let mut entry = Entry { v: Some(v.clone()), t: 0 };
        if let (true, Some(Entry { v: Some(r), t })) = (k.starts_with("account/"), theirs) {
            let mut mixed = r.clone();
            mixed["secret"] = v["secret"].clone();
            if let (Some(c), Some(mine)) = (mixed["config"].as_object_mut(), v["config"].as_object()) {
                for (name, x) in mine {
                    if !["name", "color", "title"].contains(&name.as_str()) {
                        c.insert(name.clone(), x.clone());
                    }
                }
            }
            if !same(k, &mixed, r) {
                entry = Entry { v: Some(mixed), t: t + 1 };
            }
        } else if let (true, Some(Entry { v: None, t })) = (k.starts_with("account/"), theirs) {
            // Eliminato altrove, ma appena collegato qui: l'utente lo vuole.
            entry.t = t + 1;
        }
        map.insert(k.clone(), entry);
    }
    map
}

// ---------------------------------------------------------------- applicazione

/// Porta su questo dispositivo le differenze tra la mappa e la configurazione locale.
/// Restituisce le chiavi cambiate e quelle che non è stato possibile applicare.
fn apply(st: &AppState, map: &Map, local: &Local, primary: &str) -> (usize, HashSet<String>) {
    let mut failed = HashSet::new();
    let mut done = 0;
    let mut todo: Vec<(&String, Option<Value>)> = Vec::new();
    for (k, e) in map {
        let target = match &e.v {
            Some(v) => match normalize(k, v) {
                Some(n) => Some(n),
                None => continue,
            },
            None => None,
        };
        let here = local.get(k).and_then(|v| normalize(k, v));
        // Le impostazioni non si eliminano; un account mancante è già a posto.
        if target != here && !(target.is_none() && k.starts_with("setting/")) {
            todo.push((k, target));
        }
    }

    // Account, nell'ordine del dispositivo di origine.
    let mut accounts: Vec<_> = todo.iter().filter(|(k, _)| k.starts_with("account/")).collect();
    accounts.sort_by_key(|(k, _)| map[*k].v.as_ref().and_then(|v| v["pos"].as_u64()).unwrap_or(u64::MAX));
    for (k, target) in accounts {
        let email = &k["account/".len()..];
        let r = match target {
            None if email == primary => Ok(()),
            None => {
                crate::slog!("PROFILO account {email} rimosso da un altro dispositivo");
                st.forget_account(email)
            }
            Some(v) => serde_json::from_value::<AccountEntry>(v.clone()).map_err(|e| e.to_string()).and_then(|a| {
                if a.config.email != email {
                    return Err("indirizzo non coerente".into());
                }
                st.store_secret(email, &a.secret)?;
                st.upsert_account(a.config)?;
                // Server o credenziali possono essere cambiati: si riparte da connessioni nuove.
                st.reset_connection(email);
                crate::slog!("PROFILO account {email} aggiornato");
                Ok(())
            }),
        };
        match r {
            Ok(()) => done += 1,
            Err(e) => {
                crate::slog!("PROFILO account {email} non applicato: {e}");
                failed.insert(k.to_string());
            }
        }
    }

    // Impostazioni ed elenchi: un solo salvataggio.
    let set: Vec<_> = todo.iter().filter(|(k, _)| in_settings(k)).collect();
    if !set.is_empty() {
        let r = (|| -> Result<(), String> {
            let mut cur = st.settings.lock().unwrap();
            let mut all = serde_json::to_value(&*cur).map_err(|e| e.to_string())?;
            for (k, target) in &set {
                let (group, name) = k.split_once('/').unwrap();
                if group == "setting" {
                    all[name] = target.clone().unwrap_or_default();
                    continue;
                }
                let Some(list) = all[group].as_array_mut() else { continue };
                let at = list.iter().position(|x| x["id"] == *name);
                match (at, target) {
                    (Some(i), Some(v)) => list[i] = v.clone(),
                    (None, Some(v)) => list.push(v.clone()),
                    (Some(i), None) => {
                        list.remove(i);
                    }
                    (None, None) => {}
                }
            }
            *cur = serde_json::from_value(all).map_err(|e| e.to_string())?;
            drop(cur);
            st.save_settings()
        })();
        match r {
            Ok(()) => done += set.len(),
            Err(e) => {
                crate::slog!("PROFILO impostazioni non applicate: {e}");
                failed.extend(set.iter().map(|(k, _)| k.to_string()));
            }
        }
    }

    let db = st.db.lock().unwrap();
    for (k, target) in todo.iter().filter(|(k, _)| in_db(k)) {
        let (group, name) = k.split_once('/').unwrap();
        let r = match group {
            "senders" => db.set_sender(name, target.as_ref().and_then(|v| v.as_str()).unwrap_or("")),
            _ => match (unpair(name), target) {
                (None, _) => Ok(()),
                (Some((a, t)), v) if group == "muted" => db.set_muted(&a, &t, v.as_ref().and_then(|v| v.as_bool()).unwrap_or(false)),
                (Some((a, t)), None) => db.unsnooze(&a, &t),
                (Some((a, t)), Some(v)) => db.snooze(&a, &t, v["folder"].as_str().unwrap_or("INBOX"), v["until"].as_i64().unwrap_or(0)),
            },
        };
        match r {
            Ok(()) => done += 1,
            Err(_) => {
                failed.insert(k.to_string());
            }
        }
    }
    (done, failed)
}

// ---------------------------------------------------------------- casella

/// Vero se la cartella (ultimo segmento del nome) è quella della configurazione.
pub fn is_profile_folder(display: &str) -> bool {
    display == FOLDER
}

fn find_folder(s: &mut ImapSession) -> Result<Option<String>, String> {
    let names = s.list(Some(""), Some("*")).map_err(|e| e.to_string())?;
    let found = names
        .iter()
        .find(|n| n.name().rsplit(n.delimiter().unwrap_or("/")).next().is_some_and(is_profile_folder))
        .map(|n| n.name().to_string());
    Ok(found)
}

fn ensure_folder(s: &mut ImapSession) -> Result<String, String> {
    if let Some(f) = find_folder(s)? {
        return Ok(f);
    }
    if s.create(FOLDER).is_ok() {
        return Ok(FOLDER.into());
    }
    // Alcuni server accettano cartelle solo dentro INBOX.
    let full = format!("INBOX{}{FOLDER}", mail::delimiter(s));
    s.create(&full).map_err(|e| format!("Impossibile creare la cartella {FOLDER}: {e}"))?;
    Ok(full)
}

/// File presenti nella cartella: (uid, contenuto). Gli altri messaggi si ignorano.
fn download(s: &mut ImapSession, folder: &str) -> Result<Vec<(u32, Vec<u8>)>, String> {
    let mb = s.examine(folder).map_err(|e| e.to_string())?;
    if mb.exists == 0 {
        return Ok(vec![]);
    }
    let fetches = s.uid_fetch("1:*", "(UID BODY.PEEK[])").map_err(|e| e.to_string())?;
    Ok(fetches.iter().filter_map(|f| Some((f.uid?, blob_in(f.body()?)?))).collect())
}

fn blob_in(raw: &[u8]) -> Option<Vec<u8>> {
    let m = MessageParser::default().parse(raw)?;
    m.header_raw(HEADER)?;
    let part = m.attachments().find(|p| p.attachment_name() == Some("sail.bin"))?;
    let b = part.contents();
    (b.len() > HEAD && b.starts_with(&MAGIC[..7])).then(|| b.to_vec())
}

#[derive(Clone)]
struct ProfileHeader;

impl lettre::message::header::Header for ProfileHeader {
    fn name() -> lettre::message::header::HeaderName {
        lettre::message::header::HeaderName::new_from_ascii_str(HEADER)
    }
    fn parse(_: &str) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Ok(ProfileHeader)
    }
    fn display(&self) -> lettre::message::header::HeaderValue {
        lettre::message::header::HeaderValue::new(Self::name(), "1".into())
    }
}

fn message(email: &str, blob: Vec<u8>) -> Result<Vec<u8>, String> {
    use lettre::message::{header::ContentType, Attachment, MultiPart, SinglePart};
    let me: lettre::message::Mailbox = email.parse().map_err(|e| format!("Indirizzo non valido: {e}"))?;
    let text = "Questo messaggio contiene la configurazione di Sail, cifrata con la tua passphrase.\r\n\
                Serve a ritrovare account, firme e preferenze sugli altri dispositivi.\r\n\r\n\
                Non eliminarlo e non spostarlo: Sail lo aggiorna da solo.";
    let m = lettre::Message::builder()
        .from(me.clone())
        .to(me)
        .subject("Configurazione di Sail (cifrata)")
        .message_id(Some(format!("<{}>", crate::new_message_id(email))))
        .header(ProfileHeader)
        .multipart(
            MultiPart::mixed()
                .singlepart(SinglePart::plain(text.to_string()))
                .singlepart(Attachment::new("sail.bin".into()).body(blob, ContentType::parse("application/octet-stream").unwrap())),
        )
        .map_err(|e| e.to_string())?;
    Ok(m.formatted())
}

/// Elimina i file ormai superati, e solo quelli.
fn discard(s: &mut ImapSession, folder: &str, uids: &[u32], gmail_trash: Option<&str>) -> Result<(), String> {
    if uids.is_empty() {
        return Ok(());
    }
    let set = uids.iter().map(|u| u.to_string()).collect::<Vec<_>>().join(",");
    if let Some(trash) = gmail_trash {
        // Su Gmail "eliminare" da un'etichetta lascia la copia in Tutti i messaggi.
        return mail::move_messages(s, folder, &set, trash);
    }
    s.select(folder).map_err(|e| e.to_string())?;
    s.uid_store(&set, "+FLAGS (\\Deleted)").map_err(|e| e.to_string())?;
    if s.uid_expunge(&set).is_err() {
        s.expunge().map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn trash_of(st: &AppState, email: &str) -> Result<Option<String>, String> {
    if !st.account(email)?.is_gmail() {
        return Ok(None);
    }
    // Dal server e non dalla cache, che su un dispositivo nuovo è ancora vuota.
    let folders = st.with_session(email, Slot::Sync, |s| mail::list_folders(s, email))?;
    Ok(folders.into_iter().find(|f| f.role == "trash").map(|f| f.name))
}

// ---------------------------------------------------------------- giro di sincronizzazione

fn load_state(st: &AppState, pass: &str) -> Option<Map> {
    open(pass, &std::fs::read(state_path(st)).ok()?)
}

fn save_state(st: &AppState, pass: &str, generation: u64, map: &Map) -> Result<(), String> {
    write_atomic(&state_path(st), &seal(pass, generation, map)?)
}

/// Quello che c'è nella casella, per la chiave in uso.
struct Remote {
    map: Map,
    /// Da eliminare dopo aver scritto il file nuovo.
    old: Vec<u32>,
    /// Un solo file, della chiave in uso, già identico a `map`.
    single: bool,
}

fn read_remote(files: &[(u32, Vec<u8>)], pass: &str, generation: u64) -> Result<Remote, ProfileError> {
    let mut map = Map::new();
    let mut opened = 0;
    for (_, blob) in files {
        if !blob.starts_with(MAGIC) {
            return fail("version", E_VERSION);
        }
        match open(pass, blob) {
            Some(m) => {
                merge(&mut map, m);
                opened += 1;
            }
            None if generation_of(blob) > generation => return fail("passphrase", E_CHANGED),
            // Chiave precedente o file rovinato: lo sostituisce la copia di questo dispositivo.
            None => {}
        }
    }
    Ok(Remote { map, old: files.iter().map(|(u, _)| *u).collect(), single: files.len() == 1 && opened == 1 })
}

/// Un giro completo. Restituisce quante voci sono cambiate su questo dispositivo.
/// Va chiamata con `profile_lock` già preso.
fn run(st: &AppState, cfg: &Config) -> Result<usize, ProfileError> {
    let pass = st.secret(SECRET)?.ok_or("Passphrase non trovata nel Portachiavi: inseriscila di nuovo".to_string());
    let pass = pass.map_err(|message| ProfileError { kind: "passphrase", message })?;
    let known = load_state(st, &pass);
    let mut local = collect(st)?;

    // File delle impostazioni o cache ricreati da zero: i valori predefiniti non sono
    // modifiche dell'utente, si riprendono quelli salvati.
    let settings_ok = !st.settings_lost.load(std::sync::atomic::Ordering::Relaxed);
    let db_ok = st.db.lock().unwrap().meta("profile").is_some();
    let trusted = |k: &str| (!in_settings(k) || settings_ok) && (!in_db(k) || db_ok);

    let mut map = known.clone().unwrap_or_default();
    let changed = known.is_some() && stamp_changes(&mut map, &local, now_ms(), trusted);

    let email = cfg.primary.as_str();
    let last = st.profile.lock().unwrap().stamp.take();
    // `None` anche se la cartella non esiste: in quel caso si crea.
    let stamp = |s: &mut ImapSession, folder: &str| mail::folder_stamp(s, folder, false).ok();
    let folder = st.with_session(email, Slot::Sync, ensure_folder)?;
    let current = st.with_session(email, Slot::Sync, |s| Ok(stamp(s, &folder)))?;
    if known.is_some() && !changed && settings_ok && db_ok && last.is_some() && last == current {
        st.profile.lock().unwrap().stamp = last;
        return Ok(0);
    }

    let files = st.with_session(email, Slot::Sync, |s| download(s, &folder))?;
    let remote = read_remote(&files, &pass, cfg.generation)?;
    if known.is_none() {
        map = join(&local, &remote.map);
    }
    merge(&mut map, remote.map.clone());
    let now = now_ms();
    for e in map.values_mut().filter(|e| e.t == 0) {
        e.t = now;
    }
    map.retain(|_, e| e.v.is_some() || e.t > now - TOMBSTONE_MS);

    // Prima si applica e poi si salva lo stato: se Sail si chiude a metà, al prossimo avvio
    // i valori vecchi non sembrano modifiche recenti.
    local.retain(|k, _| trusted(k) || known.is_none());
    let (applied, failed) = apply(st, &map, &local, email);

    let uploaded = !remote.single || remote.map != map;
    if uploaded {
        let raw = message(email, seal(&pass, cfg.generation, &map)?)?;
        let trash = trash_of(st, email)?;
        // Prima il file nuovo, poi via i vecchi: la casella non resta mai senza configurazione.
        st.with_session(email, Slot::Sync, |s| mail::append_to_folder(s, &folder, &raw))?;
        st.with_session(email, Slot::Sync, |s| discard(s, &folder, &remote.old, trash.as_deref()))?;
        crate::slog!("PROFILO inviato: {} voci, {} byte", map.len(), raw.len());
    }

    // Le voci non applicate restano come prima, così si riprovano al giro successivo.
    let mut kept = map;
    for k in &failed {
        match known.as_ref().and_then(|m| m.get(k)) {
            Some(e) => kept.insert(k.clone(), e.clone()),
            None => kept.remove(k),
        };
    }
    save_state(st, &pass, cfg.generation, &kept)?;
    st.db.lock().unwrap().set_meta("profile", "1")?;
    if !failed.iter().any(|k| in_settings(k)) {
        st.settings_lost.store(false, std::sync::atomic::Ordering::Relaxed);
    }
    // Dopo un invio si ricontrolla al giro successivo: nel frattempo può aver scritto anche
    // un altro dispositivo, e uno STATUS preso adesso lo nasconderebbe.
    if failed.is_empty() && !uploaded {
        st.profile.lock().unwrap().stamp = current;
    }
    if applied > 0 {
        crate::slog!("PROFILO ricevuto: {applied} voci aggiornate su questo dispositivo");
    }
    Ok(applied)
}

fn run_recorded(st: &AppState, cfg: &Config) -> Result<usize, ProfileError> {
    let r = run(st, cfg);
    let mut rt = st.profile.lock().unwrap();
    match &r {
        Ok(_) => {
            rt.error = None;
            rt.last_ok = crate::db::now();
        }
        Err(e) => {
            crate::slog!("PROFILO ERRORE [{}]: {}", e.kind, e.message);
            rt.error = Some(e.clone());
        }
    }
    r
}

/// Chiamata a ogni sincronizzazione della posta. Vero se qui è cambiato qualcosa.
pub fn sync(st: &AppState) -> bool {
    let _guard = st.profile_lock.lock().unwrap();
    let Some(cfg) = read_config(st) else { return false };
    // Se la casella principale non risponde, l'errore è già segnalato dalla sua sincronizzazione.
    let down = st.sync_errors.lock().unwrap().get(&cfg.primary).is_some_and(|e| e.kind != crate::syncerr::Kind::Folder);
    if down {
        return false;
    }
    run_recorded(st, &cfg).unwrap_or(0) > 0
}

/// Rimuove un account. Se la sincronizzazione è attiva lo elimina anche dagli altri
/// dispositivi; se è la casella principale, invece, la spegne solo su questo.
pub fn remove_account(st: &AppState, email: &str) -> Result<(), String> {
    let _guard = st.profile_lock.lock().unwrap();
    if let Some(cfg) = read_config(st) {
        if cfg.primary == email {
            forget_local(st);
        } else {
            let pass = st.secret(SECRET)?.ok_or("Passphrase di sincronizzazione non trovata: inseriscila in Impostazioni → Dispositivi")?;
            let mut map = load_state(st, &pass).unwrap_or_default();
            let e = map.entry(format!("account/{email}")).or_insert(Entry { v: None, t: 0 });
            *e = Entry { v: None, t: now_ms().max(e.t + 1) };
            save_state(st, &pass, cfg.generation, &map)?;
            st.profile.lock().unwrap().stamp = None;
        }
    }
    st.forget_account(email)
}

fn forget_local(st: &AppState) {
    let _ = std::fs::remove_file(config_path(st));
    let _ = std::fs::remove_file(state_path(st));
    st.remove_secret(SECRET);
    *st.profile.lock().unwrap() = Runtime::default();
}

fn probe(st: &AppState, email: &str) -> Result<Vec<(u32, Vec<u8>)>, String> {
    st.with_session(email, Slot::Ui, |s| match find_folder(s)? {
        Some(f) => download(s, &f),
        None => Ok(vec![]),
    })
}

/// Attiva la sincronizzazione su questo dispositivo. Con `passphrase` si collega alla
/// configurazione già presente nella casella; senza, ne crea una nuova (con `replace`
/// anche al posto di una esistente di cui si è persa la passphrase).
fn enable(st: &AppState, email: &str, passphrase: Option<&str>, replace: bool) -> Result<usize, ProfileError> {
    let _guard = st.profile_lock.lock().unwrap();
    let email = st.account(email)?.email;
    if let (None, Some(cfg)) = (passphrase, read_config(st).filter(|c| c.primary == email)) {
        // Cambio di passphrase: prima si raccolgono le modifiche ancora in arrivo dagli altri.
        let _ = run(st, &cfg);
    }
    let files = probe(st, &email)?;
    if files.iter().any(|(_, b)| !b.starts_with(MAGIC)) {
        return fail("version", E_VERSION);
    }
    let newest = files.iter().map(|(_, b)| generation_of(b)).max().unwrap_or(0);
    let (pass, generation) = match passphrase {
        Some(p) => {
            let p = parse_passphrase(p)?;
            if files.is_empty() {
                return fail("missing", "In questa casella non c'è una configurazione di Sail");
            }
            let Some((_, blob)) = files.iter().filter(|(_, b)| generation_of(b) == newest).find(|(_, b)| open(&p, b).is_some()) else {
                return fail("passphrase", E_WRONG);
            };
            (p, generation_of(blob))
        }
        None if !files.is_empty() && !replace => return fail("exists", "In questa casella c'è già una configurazione di Sail"),
        None => (new_passphrase()?, (now_ms() as u64).max(newest + 1)),
    };
    // Stessa casella con una passphrase nuova: si tiene quello che questo dispositivo sapeva già.
    let known = read_config(st)
        .filter(|c| c.primary == email)
        .and_then(|_| st.secret(SECRET).ok().flatten())
        .and_then(|old| load_state(st, &old));
    st.store_secret(SECRET, &pass)?;
    match known {
        Some(m) => save_state(st, &pass, generation, &m)?,
        None => {
            let _ = std::fs::remove_file(state_path(st));
        }
    }
    let cfg = Config { primary: email, generation };
    write_config(st, &cfg)?;
    *st.profile.lock().unwrap() = Runtime::default();
    run_recorded(st, &cfg)
}

// ---------------------------------------------------------------- comandi per l'interfaccia

#[derive(Serialize)]
pub struct Status {
    primary: Option<String>,
    last_ok: i64,
    error: Option<ProfileError>,
}

#[tauri::command]
pub fn profile_status(state: tauri::State<'_, Shared>) -> Status {
    let rt = state.profile.lock().unwrap();
    Status { primary: read_config(&state).map(|c| c.primary), last_ok: rt.last_ok, error: rt.error.clone() }
}

async fn task<T: Send + 'static>(
    state: &Shared,
    f: impl FnOnce(&AppState) -> Result<T, ProfileError> + Send + 'static,
) -> Result<T, ProfileError> {
    let st = state.clone();
    tauri::async_runtime::spawn_blocking(move || f(&st)).await.map_err(|e| ProfileError::from(e.to_string()))?
}

/// C'è già una configurazione di Sail in questa casella?
#[tauri::command]
pub async fn profile_probe(state: tauri::State<'_, Shared>, email: String) -> Result<bool, ProfileError> {
    task(&state, move |st| Ok(!probe(st, &email)?.is_empty())).await
}

#[tauri::command]
pub async fn profile_enable(
    state: tauri::State<'_, Shared>,
    email: String,
    passphrase: Option<String>,
    replace: bool,
) -> Result<usize, ProfileError> {
    task(&state, move |st| {
        let n = enable(st, &email, passphrase.as_deref(), replace)?;
        st.request_sync();
        Ok(n)
    })
    .await
}

/// Disattiva su questo dispositivo; con `erase` elimina anche il file dalla casella.
#[tauri::command]
pub async fn profile_disable(state: tauri::State<'_, Shared>, erase: bool) -> Result<(), ProfileError> {
    task(&state, move |st| Ok(disable(st, erase)?)).await
}

fn disable(st: &AppState, erase: bool) -> Result<(), String> {
    let _guard = st.profile_lock.lock().unwrap();
    if let (true, Some(cfg)) = (erase, read_config(st)) {
        let uids: Vec<u32> = probe(st, &cfg.primary)?.into_iter().map(|(u, _)| u).collect();
        let trash = trash_of(st, &cfg.primary)?;
        st.with_session(&cfg.primary, Slot::Ui, |s| match find_folder(s)? {
            Some(f) => discard(s, &f, &uids, trash.as_deref()),
            None => Ok(()),
        })?;
    }
    forget_local(st);
    Ok(())
}

#[derive(Serialize)]
pub struct Passphrase {
    text: String,
    /// QR in SVG con passphrase e indirizzo, da inquadrare con un altro dispositivo.
    qr: String,
}

#[tauri::command]
pub fn profile_passphrase(state: tauri::State<'_, Shared>) -> Result<Passphrase, ProfileError> {
    let cfg = read_config(&state).ok_or("Sincronizzazione non attiva".to_string())?;
    let pass = state.secret(SECRET)?.ok_or("Passphrase non trovata nel Portachiavi".to_string())?;
    let qr = qrcode::QrCode::new(format!("sail-sync:1:{pass}:{}", cfg.primary))
        .map_err(|e| e.to_string())?
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(200, 200)
        .build();
    Ok(Passphrase { text: pretty(&pass), qr })
}

#[cfg(test)]
mod tests;
