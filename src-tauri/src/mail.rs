//! Protocolli di posta: IMAP (lettura), SMTP (invio), parsing MIME e Smart Inbox.
//!
//! Questo modulo parla solo con i server. La cache locale è in `db.rs`
//! e la sincronizzazione in `sync.rs`.

use std::collections::HashSet;
use std::net::TcpStream;

use base64::Engine;
use imap::types::{Flag, NameAttribute};
use mail_parser::{Address, HeaderValue, Message, MessageParser, MimeHeaders};
use native_tls::{TlsConnector, TlsStream};
use serde::{Deserialize, Serialize};

pub type ImapSession = imap::Session<TlsStream<TcpStream>>;

fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

// ---------------------------------------------------------------- account e accesso

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct AccountConfig {
    pub email: String,
    pub name: String,
    pub username: String,
    pub imap_host: String,
    pub imap_port: u16,
    pub smtp_host: String,
    pub smtp_port: u16,
    /// "password" (password per le app) oppure "google" (OAuth 2.0).
    #[serde(default = "default_auth")]
    pub auth: String,
    #[serde(default)]
    pub oauth_client_id: Option<String>,
    #[serde(default)]
    pub oauth_client_secret: Option<String>,
    /// Colore dell'account nella barra laterale e nell'inbox unificata.
    #[serde(default)]
    pub color: Option<String>,
    /// Titolo dell'account: mostrato solo nella barra laterale al posto dell'indirizzo.
    #[serde(default)]
    pub title: Option<String>,
}

fn default_auth() -> String {
    "password".into()
}

impl AccountConfig {
    pub fn is_gmail(&self) -> bool {
        self.imap_host.contains("gmail")
    }
}

/// Credenziale con cui autenticarsi a IMAP e SMTP.
pub enum Credential {
    Password(String),
    /// Access token OAuth 2.0, usato con il meccanismo SASL XOAUTH2.
    Bearer(String),
}

struct XOAuth2 {
    user: String,
    token: String,
}

impl imap::Authenticator for XOAuth2 {
    type Response = String;
    fn process(&self, _challenge: &[u8]) -> Self::Response {
        format!("user={}\x01auth=Bearer {}\x01\x01", self.user, self.token)
    }
}

pub fn connect(cfg: &AccountConfig, cred: &Credential) -> Result<ImapSession, String> {
    let tls = TlsConnector::builder().build().map_err(err)?;
    let kind = match cred {
        Credential::Password(_) => "password",
        Credential::Bearer(_) => "oauth",
    };
    crate::slog!("IMAP {} → {}:{} utente {} ({kind})", cfg.email, cfg.imap_host, cfg.imap_port, cfg.username);
    let client = imap::connect((cfg.imap_host.as_str(), cfg.imap_port), &cfg.imap_host, &tls)
        .map_err(|e| format!("Connessione IMAP a {} non riuscita: {e}", cfg.imap_host))
        .inspect_err(|e| crate::slog!("IMAP {} ERRORE: {e}", cfg.email))?;
    let r = match cred {
        Credential::Password(p) => client
            .login(&cfg.username, p)
            .map_err(|(e, _)| format!("Accesso IMAP rifiutato: {e}")),
        Credential::Bearer(t) => client
            .authenticate("XOAUTH2", &XOAuth2 { user: cfg.username.clone(), token: t.clone() })
            .map_err(|(e, _)| format!("Accesso IMAP con Google rifiutato: {e}")),
    };
    match &r {
        Ok(_) => crate::slog!("IMAP {} accesso riuscito", cfg.email),
        Err(e) => crate::slog!("IMAP {} ERRORE: {e}", cfg.email),
    }
    r
}

/// Come `connect`, ma se un server che ha già accettato le credenziali risponde
/// "authentication failed" riprova dopo qualche secondo: iCloud rifiuta così gli accessi
/// troppo ravvicinati o le connessioni in più, anche con la password giusta.
/// Da non usare alla configurazione, dove una password sbagliata deve fallire subito.
pub fn connect_retry(cfg: &AccountConfig, cred: &Credential) -> Result<ImapSession, String> {
    let mut last = String::new();
    for wait in [0u64, 2, 5] {
        if wait > 0 {
            crate::slog!("IMAP {} accesso rifiutato, nuovo tentativo tra {wait}s", cfg.email);
            std::thread::sleep(std::time::Duration::from_secs(wait));
        }
        match connect(cfg, cred) {
            Ok(s) => return Ok(s),
            Err(e) if matches!(cred, Credential::Password(_)) && e.to_lowercase().contains("authentication failed") => last = e,
            Err(e) => return Err(e),
        }
    }
    Err(last)
}

// ---------------------------------------------------------------- cartelle

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Folder {
    #[serde(default)]
    pub account: String,
    /// Nome completo IMAP, da usare nelle chiamate.
    pub name: String,
    /// Ultimo segmento del percorso, da mostrare.
    pub display: String,
    /// inbox | sent | drafts | trash | junk | archive | all | flagged | "" (cartella normale)
    pub role: String,
    pub depth: usize,
}

fn role_from_name(name: &str) -> &'static str {
    let n = name.to_lowercase();
    let last = n.rsplit(['/', '.']).next().unwrap_or(&n).to_string();
    match last.as_str() {
        "inbox" => "inbox",
        "sent" | "sent items" | "sent messages" | "sent mail" | "posta inviata" | "inviata" | "inviati" => "sent",
        "drafts" | "bozze" => "drafts",
        "trash" | "deleted items" | "deleted messages" | "bin" | "cestino" => "trash",
        "junk" | "spam" | "junk e-mail" | "posta indesiderata" => "junk",
        "archive" | "archivio" => "archive",
        "all mail" | "tutti i messaggi" => "all",
        _ => "",
    }
}

pub fn role_rank(r: &str) -> u8 {
    match r {
        "inbox" => 0,
        "flagged" => 1,
        "drafts" => 2,
        "sent" => 3,
        "archive" => 4,
        "all" => 5,
        "junk" => 6,
        "trash" => 7,
        _ => 10,
    }
}

pub fn list_folders(s: &mut ImapSession, account: &str) -> Result<Vec<Folder>, String> {
    let names = s.list(Some(""), Some("*")).map_err(err)?;
    let mut out = Vec::new();
    for n in names.iter() {
        let mut noselect = false;
        let mut role = String::new();
        for a in n.attributes() {
            match a {
                NameAttribute::NoSelect => noselect = true,
                NameAttribute::Custom(c) => match c.to_ascii_lowercase().as_str() {
                    "\\noselect" | "\\nonexistent" => noselect = true,
                    "\\sent" => role = "sent".into(),
                    "\\drafts" => role = "drafts".into(),
                    "\\trash" => role = "trash".into(),
                    "\\junk" => role = "junk".into(),
                    "\\archive" => role = "archive".into(),
                    "\\all" => role = "all".into(),
                    "\\flagged" => role = "flagged".into(),
                    _ => {}
                },
                _ => {}
            }
        }
        if noselect {
            continue;
        }
        let name = n.name().to_string();
        // La cartella con la configurazione cifrata non è posta: non si mostra.
        if name.rsplit(n.delimiter().unwrap_or("/")).next().is_some_and(crate::profile::is_profile_folder) {
            continue;
        }
        if name.eq_ignore_ascii_case("INBOX") {
            role = "inbox".into();
        }
        if role.is_empty() {
            role = role_from_name(&name).into();
        }
        let delim = n.delimiter().unwrap_or("/");
        let parts: Vec<&str> = name.split(delim).collect();
        out.push(Folder {
            account: account.to_string(),
            display: decode_utf7(parts.last().copied().unwrap_or(&name)),
            depth: parts.len().saturating_sub(1),
            name,
            role,
        });
    }
    out.sort_by(|a, b| role_rank(&a.role).cmp(&role_rank(&b.role)).then(a.name.cmp(&b.name)));
    Ok(out)
}

/// Decodifica i nomi di cartella in UTF-7 modificato (RFC 3501), es. "Posta &AOk-" -> "Posta é".
fn decode_utf7(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        let end = rest.find('-').unwrap_or(rest.len());
        let chunk = &rest[..end];
        if chunk.is_empty() {
            out.push('&');
        } else {
            let b64: String = chunk.replace(',', "/");
            let bytes = base64::engine::general_purpose::STANDARD_NO_PAD
                .decode(b64.trim_end_matches('='))
                .unwrap_or_default();
            let units: Vec<u16> = bytes.chunks(2).filter(|c| c.len() == 2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
            out.push_str(&String::from_utf16_lossy(&units));
        }
        rest = if end < rest.len() { &rest[end + 1..] } else { "" };
    }
    out.push_str(rest);
    out
}

// ---------------------------------------------------------------- intestazioni

/// Riga di intestazione salvata nella cache per ogni messaggio.
#[derive(Serialize, Clone, Debug, Default)]
pub struct Header {
    pub uid: u32,
    pub message_id: String,
    pub thread_id: String,
    pub from_name: String,
    pub from_email: String,
    pub to: String,
    pub subject: String,
    pub date: i64,
    pub seen: bool,
    pub flagged: bool,
    pub has_attachments: bool,
    /// Categoria Smart Inbox: people | notification | newsletter
    pub category: String,
}

fn first_addr(a: Option<&Address>) -> (String, String) {
    match a.and_then(|a| a.first()) {
        Some(x) => (
            x.name().unwrap_or_default().to_string(),
            x.address().unwrap_or_default().to_string(),
        ),
        None => (String::new(), String::new()),
    }
}

fn all_addrs(a: Option<&Address>) -> Vec<String> {
    let Some(a) = a else { return vec![] };
    a.iter()
        .map(|x| match (x.name(), x.address()) {
            (Some(n), Some(e)) if !n.is_empty() => format!("{n} <{e}>"),
            (_, Some(e)) => e.to_string(),
            (Some(n), None) => n.to_string(),
            _ => String::new(),
        })
        .filter(|s| !s.is_empty())
        .collect()
}

fn header_ids(v: &HeaderValue) -> Vec<String> {
    match v {
        HeaderValue::Text(t) => vec![t.to_string()],
        HeaderValue::TextList(l) => l.iter().map(|t| t.to_string()).collect(),
        _ => vec![],
    }
}

/// Smart Inbox: separa persone, notifiche automatiche e newsletter usando
/// solo le intestazioni standard.
fn categorize(msg: &Message, from_email: &str) -> &'static str {
    let has = |h: &str| msg.header_raw(h).is_some();
    if has("List-Unsubscribe") || has("List-Id") {
        return "newsletter";
    }
    let precedence = msg.header_raw("Precedence").unwrap_or_default().to_lowercase();
    let auto = msg.header_raw("Auto-Submitted").unwrap_or("no").trim().to_lowercase();
    let local = from_email.split('@').next().unwrap_or_default().to_lowercase();
    const BOTS: [&str; 10] = [
        "noreply", "no-reply", "donotreply", "do-not-reply", "notification", "notifications",
        "alert", "mailer-daemon", "postmaster", "automated",
    ];
    if auto != "no"
        || precedence.contains("bulk")
        || precedence.contains("auto")
        || BOTS.iter().any(|b| local.contains(b))
    {
        return "notification";
    }
    "people"
}

/// Chiave di conversazione: il primo Message-ID della catena References,
/// oppure In-Reply-To, oppure il Message-ID del messaggio stesso.
fn thread_key(m: &Message, own_id: &str, fallback: &str) -> String {
    if let Some(first) = header_ids(m.references()).into_iter().next() {
        return first;
    }
    if let Some(first) = header_ids(m.in_reply_to()).into_iter().next() {
        return first;
    }
    if !own_id.is_empty() {
        return own_id.to_string();
    }
    fallback.to_string()
}

fn header_from_fetch(f: &imap::types::Fetch, folder: &str) -> Option<Header> {
    let uid = f.uid?;
    let flags = f.flags();
    let raw = f.header().unwrap_or(&[]);
    let m = MessageParser::default().parse(raw);
    let mut h = Header {
        uid,
        seen: flags.iter().any(|x| matches!(x, Flag::Seen)),
        flagged: flags.iter().any(|x| matches!(x, Flag::Flagged)),
        has_attachments: f
            .bodystructure()
            .map(|b| format!("{b:?}").to_lowercase().contains("attachment"))
            .unwrap_or(false),
        category: "people".into(),
        subject: "(nessun oggetto)".into(),
        ..Default::default()
    };
    if let Some(m) = &m {
        // Copie della configurazione in "Tutti i messaggi" o nel Cestino di Gmail. In Posta in
        // arrivo invece si mostra tutto: nessuno deve poter spedire un messaggio invisibile.
        if m.header_raw(crate::profile::HEADER).is_some() && !folder.eq_ignore_ascii_case("INBOX") {
            return None;
        }
        let (n, e) = first_addr(m.from());
        h.category = categorize(m, &e).into();
        h.from_name = n;
        h.from_email = e;
        h.to = all_addrs(m.to()).join(", ");
        if let Some(s) = m.subject() {
            h.subject = s.to_string();
        }
        h.date = m.date().map(|d| d.to_timestamp()).unwrap_or(0);
        h.message_id = m.message_id().unwrap_or_default().to_string();
        h.thread_id = thread_key(m, &h.message_id, &format!("{folder}:{uid}"));
    }
    if h.date == 0 {
        h.date = f.internal_date().map(|d| d.timestamp()).unwrap_or(0);
    }
    if h.thread_id.is_empty() {
        h.thread_id = format!("{folder}:{uid}");
    }
    Some(h)
}

const HEADER_QUERY: &str = "(UID FLAGS INTERNALDATE BODYSTRUCTURE BODY.PEEK[HEADER])";

/// Intestazioni per numero di sequenza (primo scaricamento: gli ultimi N messaggi).
pub fn fetch_headers_seq(s: &mut ImapSession, folder: &str, range: &str) -> Result<Vec<Header>, String> {
    let fetches = s.fetch(range, HEADER_QUERY).map_err(err)?;
    Ok(fetches.iter().filter_map(|f| header_from_fetch(f, folder)).collect())
}

/// Intestazioni per UID (scaricamenti successivi: solo i nuovi).
pub fn fetch_headers_uid(s: &mut ImapSession, folder: &str, range: &str) -> Result<Vec<Header>, String> {
    let fetches = s.uid_fetch(range, HEADER_QUERY).map_err(err)?;
    Ok(fetches.iter().filter_map(|f| header_from_fetch(f, folder)).collect())
}

/// Impronta di una cartella senza selezionarla: messaggi, UIDNEXT, UIDVALIDITY e,
/// se il server supporta CONDSTORE, HIGHESTMODSEQ (cambia a ogni flag modificato).
pub fn folder_stamp(s: &mut ImapSession, folder: &str, condstore: bool) -> Result<String, String> {
    let items = if condstore { "(MESSAGES UIDNEXT UIDVALIDITY HIGHESTMODSEQ)" } else { "(MESSAGES UIDNEXT UIDVALIDITY)" };
    let quoted = format!("\"{}\"", folder.replace('\\', "\\\\").replace('"', "\\\""));
    let raw = s.run_command_and_read_response(format!("STATUS {quoted} {items}")).map_err(err)?;
    let text = String::from_utf8_lossy(&raw);
    // "* STATUS nome (MESSAGES 12 UIDNEXT 345 ...)": basta la parte tra le ultime parentesi.
    let line = text.lines().find(|l| l.starts_with("* STATUS")).ok_or("Risposta STATUS mancante")?;
    let inner = line.rsplit_once('(').and_then(|(_, r)| r.split_once(')')).map(|(i, _)| i).ok_or("Risposta STATUS non valida")?;
    Ok(inner.trim().to_string())
}

/// Corpi di più messaggi con un solo comando (per l'indicizzazione in background).
pub fn fetch_raw_many(s: &mut ImapSession, folder: &str, uids: &[u32]) -> Result<Vec<(u32, Vec<u8>)>, String> {
    s.examine(folder).map_err(err)?;
    let set = uids.iter().map(|u| u.to_string()).collect::<Vec<_>>().join(",");
    let fetches = s.uid_fetch(set, "(UID BODY.PEEK[])").map_err(err)?;
    Ok(fetches.iter().filter_map(|f| Some((f.uid?, f.body()?.to_vec()))).collect())
}

/// Flag di tutti i messaggi da `from_uid` in poi: (uid, letto, contrassegnato).
pub fn fetch_flags(s: &mut ImapSession, from_uid: u32) -> Result<Vec<(u32, bool, bool)>, String> {
    let fetches = s.uid_fetch(format!("{from_uid}:*"), "(UID FLAGS)").map_err(err)?;
    Ok(fetches
        .iter()
        .filter_map(|f| {
            let flags = f.flags();
            Some((
                f.uid?,
                flags.iter().any(|x| matches!(x, Flag::Seen)),
                flags.iter().any(|x| matches!(x, Flag::Flagged)),
            ))
        })
        .collect())
}

pub fn fetch_raw(s: &mut ImapSession, folder: &str, uid: u32) -> Result<Vec<u8>, String> {
    s.examine(folder).map_err(err)?;
    let fetches = s.uid_fetch(uid.to_string(), "(UID BODY.PEEK[])").map_err(err)?;
    let f = fetches.iter().next().ok_or("Messaggio non trovato sul server")?;
    Ok(f.body().ok_or("Il server non ha restituito il corpo del messaggio")?.to_vec())
}

// ---------------------------------------------------------------- lettura

#[derive(Serialize, Clone, Debug)]
pub struct AttachmentInfo {
    pub index: usize,
    pub name: String,
    pub mime: String,
    pub size: usize,
}

#[derive(Serialize, Clone, Debug)]
pub struct FullMessage {
    pub account: String,
    pub folder: String,
    pub uid: u32,
    pub subject: String,
    pub from_name: String,
    pub from_email: String,
    pub reply_to: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub date: i64,
    pub html: String,
    pub text: String,
    pub attachments: Vec<AttachmentInfo>,
    pub message_id: Option<String>,
    pub references: Vec<String>,
    pub seen: bool,
    pub flagged: bool,
    /// Disiscrizione dalla newsletter (List-Unsubscribe): link https e/o indirizzo mailto.
    pub unsubscribe_url: Option<String>,
    pub unsubscribe_mailto: Option<String>,
    /// Il link https accetta la disiscrizione con un clic (RFC 8058).
    pub unsubscribe_one_click: bool,
    /// HTML originale (non ripulito) per riaprire una bozza nel composer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft_html: Option<String>,
}

/// Link di disiscrizione da `List-Unsubscribe: <mailto:...>, <https://...>`.
fn unsubscribe_links(m: &Message) -> (Option<String>, Option<String>, bool) {
    let raw = m.header_raw("List-Unsubscribe").unwrap_or_default().replace(['\r', '\n'], "");
    let mut url = None;
    let mut mailto = None;
    for part in raw.split(',') {
        let v = part.trim().trim_start_matches('<').trim_end_matches('>').trim().to_string();
        if v.starts_with("https://") || v.starts_with("http://") {
            url.get_or_insert(v);
        } else if let Some(x) = v.strip_prefix("mailto:") {
            mailto.get_or_insert(x.to_string());
        }
    }
    let one_click = m
        .header_raw("List-Unsubscribe-Post")
        .map(|v| v.to_lowercase().contains("one-click"))
        .unwrap_or(false);
    (url, mailto, one_click)
}

/// Testo semplice per l'indice di ricerca.
pub fn plain_text(raw: &[u8]) -> String {
    let Some(m) = MessageParser::default().parse(raw) else { return String::new() };
    if let Some(t) = m.body_text(0) {
        return t.chars().take(20_000).collect();
    }
    let html = m.body_html(0).map(|h| h.to_string()).unwrap_or_default();
    let mut out = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(c),
            _ => {}
        }
        if out.len() > 20_000 {
            break;
        }
    }
    out
}

fn sanitize_html(html: &str) -> String {
    let generic: HashSet<&str> = [
        "style", "align", "valign", "bgcolor", "color", "width", "height", "border",
        "cellpadding", "cellspacing", "dir", "class",
    ]
    .into_iter()
    .collect();
    ammonia::Builder::default()
        .clean_content_tags(["script"].into_iter().collect())
        .add_tags(["style", "font", "center"])
        .add_generic_attributes(generic)
        .add_tag_attributes("font", ["face", "size", "color"])
        .url_schemes(["http", "https", "mailto", "cid", "data"].into_iter().collect())
        .link_rel(Some("noopener noreferrer"))
        .clean(html)
        .to_string()
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

pub fn parse_full(account: &str, folder: &str, uid: u32, raw: &[u8]) -> Result<FullMessage, String> {
    let m = MessageParser::default().parse(raw).ok_or("Messaggio non leggibile")?;
    let (from_name, from_email) = first_addr(m.from());
    let (_, reply_to) = first_addr(m.reply_to());
    let text = m.body_text(0).map(|t| t.to_string()).unwrap_or_default();
    let mut html = match m.body_html(0) {
        Some(h) => h.to_string(),
        None => format!("<pre style=\"white-space:pre-wrap;font-family:inherit\">{}</pre>", escape(&text)),
    };

    // Immagini incorporate (cid:) -> data URI, così si vedono senza rete.
    let mut inline = HashSet::new();
    let mut attachments = Vec::new();
    for (i, part) in m.attachments().enumerate() {
        let mime = part
            .content_type()
            .map(|c| format!("{}/{}", c.ctype(), c.subtype().unwrap_or("octet-stream")))
            .unwrap_or_else(|| "application/octet-stream".into());
        if let Some(cid) = part.content_id() {
            let needle = format!("cid:{}", cid.trim_matches(['<', '>']));
            if html.contains(&needle) && part.contents().len() < 5_000_000 {
                let data = base64::engine::general_purpose::STANDARD.encode(part.contents());
                html = html.replace(&needle, &format!("data:{mime};base64,{data}"));
                inline.insert(i);
                continue;
            }
        }
        attachments.push(AttachmentInfo {
            index: i,
            name: part.attachment_name().unwrap_or("allegato").to_string(),
            mime,
            size: part.contents().len(),
        });
    }

    let (unsubscribe_url, unsubscribe_mailto, unsubscribe_one_click) = unsubscribe_links(&m);
    let is_draft = m.header_raw("X-Sail-Draft").is_some() || folder.to_lowercase().contains("draft") || folder.to_lowercase().contains("bozze");
    let draft_html = if is_draft { Some(sanitize_html(&html)) } else { None };
    let mut references = header_ids(m.references());
    if references.is_empty() {
        references = header_ids(m.in_reply_to());
    }
    Ok(FullMessage {
        account: account.to_string(),
        folder: folder.to_string(),
        uid,
        subject: m.subject().unwrap_or("(nessun oggetto)").to_string(),
        from_name,
        from_email: from_email.clone(),
        reply_to: if reply_to.is_empty() { from_email } else { reply_to },
        to: all_addrs(m.to()),
        cc: all_addrs(m.cc()),
        bcc: all_addrs(m.bcc()),
        date: m.date().map(|d| d.to_timestamp()).unwrap_or(0),
        html: sanitize_html(&html),
        text,
        attachments,
        message_id: m.message_id().map(|id| format!("<{id}>")),
        references: references.into_iter().map(|r| format!("<{r}>")).collect(),
        seen: true,
        flagged: false,
        unsubscribe_url,
        unsubscribe_mailto,
        unsubscribe_one_click,
        draft_html,
    })
}

/// Contenuto e nome di un allegato (indice come in `FullMessage::attachments`).
pub fn attachment(raw: &[u8], index: usize) -> Result<(String, Vec<u8>), String> {
    let m = MessageParser::default().parse(raw).ok_or("Messaggio non leggibile")?;
    let part = m.attachment(index as u32).ok_or("Allegato non trovato")?;
    Ok((part.attachment_name().unwrap_or("allegato").to_string(), part.contents().to_vec()))
}

// ---------------------------------------------------------------- azioni

pub fn store_flag(s: &mut ImapSession, folder: &str, uids: &str, flag: &str, on: bool) -> Result<(), String> {
    s.select(folder).map_err(err)?;
    let op = if on { "+FLAGS" } else { "-FLAGS" };
    s.uid_store(uids, format!("{op} ({flag})")).map_err(err)?;
    Ok(())
}

pub fn move_messages(s: &mut ImapSession, from: &str, uids: &str, to: &str) -> Result<(), String> {
    s.select(from).map_err(err)?;
    if s.uid_mv(uids, to).is_ok() {
        return Ok(());
    }
    // Server senza estensione MOVE: copia + elimina.
    s.uid_copy(uids, to).map_err(err)?;
    s.uid_store(uids, "+FLAGS (\\Deleted)").map_err(err)?;
    s.expunge().map_err(err)?;
    Ok(())
}

/// Separatore gerarchico delle cartelle sul server (di solito "/" o ".").
pub fn delimiter(s: &mut ImapSession) -> String {
    s.list(Some(""), Some(""))
        .ok()
        .and_then(|l| l.iter().next().and_then(|n| n.delimiter().map(str::to_string)))
        .unwrap_or_else(|| "/".into())
}

/// Crea, rinomina o elimina una cartella; restituisce il nome completo risultante.
pub fn folder_op(s: &mut ImapSession, op: &str, name: &str, arg: &str) -> Result<String, String> {
    let d = delimiter(s);
    match op {
        "create" => {
            let full = if name.is_empty() { arg.to_string() } else { format!("{name}{d}{arg}") };
            s.create(&full).map_err(err)?;
            let _ = s.subscribe(&full);
            Ok(full)
        }
        "rename" => {
            let parent = name.rsplit_once(d.as_str()).map(|(p, _)| p.to_string());
            let full = match parent {
                Some(p) => format!("{p}{d}{arg}"),
                None => arg.to_string(),
            };
            s.rename(name, &full).map_err(err)?;
            let _ = s.unsubscribe(name);
            let _ = s.subscribe(&full);
            Ok(full)
        }
        "delete" => {
            let _ = s.unsubscribe(name);
            s.delete(name).map_err(err)?;
            Ok(String::new())
        }
        "empty" => {
            let mb = s.select(name).map_err(err)?;
            if mb.exists > 0 {
                s.uid_store("1:*", "+FLAGS (\\Deleted)").map_err(err)?;
                s.expunge().map_err(err)?;
            }
            Ok(name.to_string())
        }
        _ => Err(format!("Operazione sconosciuta: {op}")),
    }
}

pub fn append_to_folder(s: &mut ImapSession, folder: &str, raw: &[u8]) -> Result<(), String> {
    s.append_with_flags(folder, raw, &[Flag::Seen]).map_err(err)
}

/// Salva una bozza: elimina le copie precedenti (stesso Message-ID) e aggiunge quella nuova.
pub fn save_draft(s: &mut ImapSession, folder: &str, raw: &[u8], message_id: &str) -> Result<(), String> {
    delete_by_message_id(s, folder, message_id)?;
    s.append_with_flags(folder, raw, &[Flag::Seen, Flag::Draft]).map_err(err)
}

pub fn delete_by_message_id(s: &mut ImapSession, folder: &str, message_id: &str) -> Result<(), String> {
    s.select(folder).map_err(err)?;
    let id = message_id.replace('"', "");
    let uids = s.uid_search(format!("HEADER Message-ID \"{id}\"")).map_err(err)?;
    if !uids.is_empty() {
        let set = uids.iter().map(|u| u.to_string()).collect::<Vec<_>>().join(",");
        s.uid_store(&set, "+FLAGS (\\Deleted)").map_err(err)?;
        if s.uid_expunge(&set).is_err() {
            s.expunge().map_err(err)?;
        }
    }
    Ok(())
}

/// Ricerca sul server (testo completo) in una cartella. Restituisce gli UID trovati.
pub fn search_text(s: &mut ImapSession, folder: &str, words: &[String], gmail: bool) -> Result<HashSet<u32>, String> {
    s.examine(folder).map_err(err)?;
    let clean: Vec<String> = words.iter().map(|w| w.replace(['"', '\\'], "")).filter(|w| !w.is_empty()).collect();
    if clean.is_empty() || clean.iter().any(|w| !w.is_ascii()) {
        return Ok(HashSet::new());
    }
    let q = if gmail {
        format!("X-GM-RAW \"{}\"", clean.join(" "))
    } else {
        clean.iter().map(|w| format!("TEXT \"{w}\"")).collect::<Vec<_>>().join(" ")
    };
    s.uid_search(q).map_err(err)
}

// ---------------------------------------------------------------- invio

#[derive(Deserialize, Clone, Debug)]
pub struct Outgoing {
    pub to: String,
    #[serde(default)]
    pub cc: String,
    #[serde(default)]
    pub bcc: String,
    pub subject: String,
    pub html: String,
    pub text: String,
    #[serde(default)]
    pub attachments: Vec<String>,
    #[serde(default)]
    pub in_reply_to: Option<String>,
    #[serde(default)]
    pub references: Vec<String>,
    /// Message-ID fisso (bozze: ogni salvataggio sostituisce il precedente).
    #[serde(default)]
    pub message_id: Option<String>,
}

/// Costruisce il messaggio (HTML + testo, con allegati). Con `draft` non servono destinatari.
pub fn build(cfg: &AccountConfig, out: Outgoing, draft: bool) -> Result<lettre::Message, String> {
    use lettre::message::{header::ContentType, Attachment, Mailbox, MultiPart};
    use lettre::Message;

    let from: Mailbox = if cfg.name.trim().is_empty() {
        cfg.email.parse()
    } else {
        format!("\"{}\" <{}>", cfg.name.replace('"', ""), cfg.email).parse()
    }
    .map_err(|e| format!("Mittente non valido: {e}"))?;

    let split = |s: &str| -> Vec<String> {
        s.split([',', ';'])
            .map(|x| x.trim().to_string())
            .filter(|x| !x.is_empty())
            .collect()
    };
    let to = split(&out.to);
    if to.is_empty() && !draft {
        return Err("Inserisci almeno un destinatario".into());
    }
    let mut b = Message::builder().from(from).subject(out.subject);
    if let Some(id) = &out.message_id {
        b = b.message_id(Some(id.clone()));
    }
    if draft {
        b = b.header(DraftHeader);
    }
    // Nelle bozze gli indirizzi incompleti si saltano invece di dare errore.
    for a in to {
        match a.parse() {
            Ok(m) => b = b.to(m),
            Err(e) if !draft => return Err(format!("Destinatario non valido \"{a}\": {e}")),
            Err(_) => {}
        }
    }
    for a in split(&out.cc) {
        match a.parse() {
            Ok(m) => b = b.cc(m),
            Err(e) if !draft => return Err(format!("Cc non valido \"{a}\": {e}")),
            Err(_) => {}
        }
    }
    for a in split(&out.bcc) {
        match a.parse() {
            Ok(m) => b = b.bcc(m),
            Err(e) if !draft => return Err(format!("Ccn non valido \"{a}\": {e}")),
            Err(_) => {}
        }
    }
    if let Some(id) = out.in_reply_to.clone() {
        b = b.in_reply_to(id.clone());
        let mut refs = out.references.clone();
        if !refs.contains(&id) {
            refs.push(id);
        }
        b = b.references(refs.join(" "));
    }

    let alt = MultiPart::alternative_plain_html(out.text, out.html);
    let body = if out.attachments.is_empty() {
        alt
    } else {
        let mut mixed = MultiPart::mixed().multipart(alt);
        for path in &out.attachments {
            let bytes = std::fs::read(path).map_err(|e| format!("Allegato \"{path}\" non leggibile: {e}"))?;
            let name = std::path::Path::new(path)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "allegato".into());
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            let ct = ContentType::parse(mime.as_ref()).unwrap_or(ContentType::parse("application/octet-stream").unwrap());
            mixed = mixed.singlepart(Attachment::new(name).body(bytes, ct));
        }
        mixed
    };
    b.multipart(body).map_err(err)
}

/// Intestazione che marca le bozze salvate da Sail.
#[derive(Clone)]
struct DraftHeader;

impl lettre::message::header::Header for DraftHeader {
    fn name() -> lettre::message::header::HeaderName {
        lettre::message::header::HeaderName::new_from_ascii_str("X-Sail-Draft")
    }
    fn parse(_: &str) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Ok(DraftHeader)
    }
    fn display(&self) -> lettre::message::header::HeaderValue {
        lettre::message::header::HeaderValue::new(Self::name(), "1".into())
    }
}

/// Bozza in formato RFC 5322, da salvare nella cartella Bozze.
pub fn draft_bytes(cfg: &AccountConfig, out: Outgoing) -> Result<Vec<u8>, String> {
    Ok(build(cfg, out, true)?.formatted())
}

/// Invia via SMTP e restituisce il messaggio RFC 5322.
pub fn send(cfg: &AccountConfig, cred: &Credential, out: Outgoing) -> Result<Vec<u8>, String> {
    use lettre::transport::smtp::authentication::{Credentials, Mechanism};
    use lettre::{SmtpTransport, Transport};
    let email = build(cfg, out, false)?;

    let builder = if cfg.smtp_port == 465 {
        SmtpTransport::relay(&cfg.smtp_host)
    } else {
        SmtpTransport::starttls_relay(&cfg.smtp_host)
    }
    .map_err(err)?;
    let builder = builder.port(cfg.smtp_port);
    let builder = match cred {
        Credential::Password(p) => builder.credentials(Credentials::new(cfg.username.clone(), p.clone())),
        Credential::Bearer(t) => builder
            .credentials(Credentials::new(cfg.username.clone(), t.clone()))
            .authentication(vec![Mechanism::Xoauth2]),
    };
    builder.build().send(&email).map_err(|e| format!("Invio SMTP non riuscito: {e}"))?;
    Ok(email.formatted())
}
