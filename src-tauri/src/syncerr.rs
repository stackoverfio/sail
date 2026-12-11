//! Errori di sincronizzazione spiegati: da un messaggio tecnico (IMAP, TLS, rete, Google)
//! si ricava il tipo di problema, una frase chiara e cosa può fare l'utente.

use serde::Serialize;

/// Tipo di problema. Il nome serializzato è quello usato dall'interfaccia.
#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Google ha revocato o fatto scadere l'autorizzazione (refresh token non valido).
    Google,
    /// Il server IMAP ha rifiutato utente o password.
    Auth,
    /// Credenziale assente nel Portachiavi.
    Credentials,
    /// Nome del server non trovato (DNS) o nessuna connessione a Internet.
    Dns,
    /// Connessione rifiutata, interrotta o chiusa.
    Network,
    /// Il server non ha risposto in tempo.
    Timeout,
    /// Certificato non valido o negoziazione TLS fallita.
    Certificate,
    /// Casella piena.
    Quota,
    /// Troppe connessioni o troppo traffico: il server limita l'account.
    Limit,
    /// La cartella non esiste più sul server.
    Folder,
    /// Il server ha risposto con un errore (NO/BAD) o una risposta incomprensibile.
    Server,
    /// Errore della cache locale (SQLite).
    Local,
    Unknown,
}

/// Cosa può fare l'utente, come pulsante nel dettaglio.
#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Ricollegare l'account Google (nuovo consenso).
    Google,
    /// Inserire una nuova password nelle impostazioni dell'account.
    Password,
    /// Riprovare: di solito il problema è passeggero.
    Retry,
}

/// Errore di un account, come lo vede l'interfaccia.
#[derive(Serialize, Clone, Debug)]
pub struct SyncError {
    pub account: String,
    /// Cartella IMAP in cui è successo, se l'errore riguarda una cartella.
    pub folder: Option<String>,
    /// Fase della sincronizzazione: "connessione", "elenco cartelle", "cartella", "cache".
    pub stage: String,
    pub kind: Kind,
    /// Titolo breve, per esempio "Accesso a Google scaduto".
    pub title: String,
    /// Spiegazione e cosa fare.
    pub hint: String,
    pub action: Option<Action>,
    /// Messaggio tecnico originale, per il log e per chi chiede assistenza.
    pub detail: String,
    /// Primo errore della serie (Unix, secondi) e ultimo.
    pub since: i64,
    pub at: i64,
    /// Giri di sincronizzazione falliti di fila.
    pub count: u32,
    /// Durata del tentativo fallito.
    pub took_ms: u64,
}

/// Errore grezzo della sincronizzazione di un account, con il punto in cui è successo.
#[derive(Debug)]
pub struct Failure {
    pub stage: &'static str,
    pub folder: Option<String>,
    pub msg: String,
}

impl Failure {
    pub fn new(stage: &'static str, folder: Option<&str>, msg: String) -> Self {
        Failure { stage, folder: folder.map(str::to_string), msg }
    }
}

/// Riconosce il tipo di errore dal messaggio. L'ordine conta: prima le cause più precise.
pub fn classify(msg: &str) -> Kind {
    let m = msg.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| m.contains(w));
    if has(&["invalid_grant", "sessione google scaduta", "expired or revoked", "accesso imap con google rifiutato"]) {
        Kind::Google
    } else if has(&["errore della cache locale"]) {
        Kind::Local
    } else if has(&["portachiavi", "keychain", "no matching entry", "credenziale non trovata"]) {
        Kind::Credentials
    } else if has(&["overquota", "over quota", "quota exceeded", "mailbox is full", "mailbox full", "casella piena"]) {
        Kind::Quota
    } else if has(&["[limit]", "too many", "bandwidth", "rate limit", "throttl", "exceeded command"]) {
        Kind::Limit
    } else if has(&["authenticationfailed", "authentication failed", "invalid credentials", "[auth]", "login failed", "accesso imap rifiutato", "logindisabled", "web login required", "application-specific password"]) {
        Kind::Auth
    } else if has(&["certificate", "certificato", "x509", "self signed", "self-signed", "handshake", "ssl", "tls", "osstatus -98"]) {
        Kind::Certificate
    } else if has(&["timed out", "timeout", "tempo scaduto", "os error 60)", "os error 110)", "os error 10060)"]) {
        Kind::Timeout
    } else if has(&["failed to lookup", "nodename nor servname", "name or service not known", "no such host", "temporary failure in name resolution", "dns error", "os error 8)", "os error 11001)"]) {
        Kind::Dns
    } else if has(&[
        "connection refused",
        "connection reset",
        "connection closed",
        "connection lost",
        "connessione caduta",
        "broken pipe",
        "network is unreachable",
        "network is down",
        "no route to host",
        "unexpected eof",
        "not connected",
        "connessione imap a",
        "richiesta a google non riuscita",
    ]) {
        Kind::Network
    } else if has(&["[nonexistent]", "doesn't exist", "does not exist", "unknown mailbox", "no such mailbox", "mailbox not found", "folder not found"]) {
        Kind::Folder
    } else if has(&["no response", "bad response", "[unavailable]", "[serverbug]", "[cannot]", "[inuse]", "unable to parse", "parse error", "invalid response"]) {
        Kind::Server
    } else {
        Kind::Unknown
    }
}

/// Titolo, spiegazione e azione suggerita per un tipo di errore.
fn explain(kind: Kind, host: &str, folder: Option<&str>) -> (String, String, Option<Action>) {
    let server = if host.is_empty() { "il server".to_string() } else { host.to_string() };
    let (t, h, a): (&str, String, Option<Action>) = match kind {
        Kind::Google => (
            "Accesso a Google scaduto o revocato",
            "Google non accetta più l'autorizzazione data a Sail: hai cambiato la password, hai tolto Sail dalle app collegate, oppure il client OAuth è in modalità \"Test\", dove l'accesso scade dopo 7 giorni. Ricollega l'account; se si ripete ogni settimana, pubblica il client OAuth in Google Cloud (Schermata di consenso OAuth → Pubblica app).".into(),
            Some(Action::Google),
        ),
        Kind::Auth => (
            "Il server ha rifiutato l'accesso",
            format!("{server} non accetta utente o password. Se hai cambiato la password, o se il provider richiede una password per le app (iCloud, Gmail, Yahoo con verifica in due passaggi), creane una nuova e inseriscila nelle impostazioni dell'account."),
            Some(Action::Password),
        ),
        Kind::Credentials => (
            "Password non trovata nel Portachiavi",
            "Sail non riesce a leggere la password salvata. Se il sistema ha chiesto l'accesso al Portachiavi, consentilo; altrimenti inserisci di nuovo la password nelle impostazioni dell'account.".into(),
            Some(Action::Password),
        ),
        Kind::Dns => (
            "Server non raggiungibile",
            format!("Il nome {server} non è stato trovato. Di solito vuol dire che il Mac non è connesso a Internet in questo momento; se la connessione funziona, controlla l'indirizzo del server nelle impostazioni. Sail riprova da solo."),
            Some(Action::Retry),
        ),
        Kind::Network => (
            "Connessione interrotta",
            format!("La connessione con {server} è stata rifiutata o si è chiusa a metà. Capita con una rete instabile, dopo lo stop del Mac o quando il server chiude le connessioni inattive. Sail riprova da solo: se continua, controlla la rete o eventuali VPN e firewall."),
            Some(Action::Retry),
        ),
        Kind::Timeout => (
            "Il server non risponde",
            format!("{server} non ha risposto in tempo. Può essere lento o sovraccarico, oppure la rete è molto lenta. Sail riprova da solo al prossimo giro."),
            Some(Action::Retry),
        ),
        Kind::Certificate => (
            "Problema con il certificato del server",
            format!("La connessione sicura con {server} non è stata stabilita: il certificato è scaduto, è emesso per un altro nome oppure la rete (Wi-Fi pubblico, antivirus, proxy aziendale) intercetta la connessione. Controlla il nome del server nelle impostazioni dell'account e prova un'altra rete. Sail non scarica posta senza una connessione verificata."),
            None,
        ),
        Kind::Quota => (
            "Casella di posta piena",
            "Il provider segnala che lo spazio è esaurito: finché non lo liberi (svuota Cestino e Spam, elimina allegati grandi) o non aumenti lo spazio, alcune operazioni falliscono e la posta in arrivo può essere respinta.".into(),
            None,
        ),
        Kind::Limit => (
            "Il server sta limitando l'account",
            format!("{server} segnala troppe connessioni contemporanee o troppo traffico. Succede se lo stesso account è aperto su molti dispositivi o dopo un primo scaricamento grande. Di solito passa da solo in qualche minuto; se si ripete, chiudi la posta su altri dispositivi."),
            Some(Action::Retry),
        ),
        Kind::Folder => (
            "Cartella non trovata sul server",
            format!(
                "La cartella {} non esiste più sul server: probabilmente è stata rinominata o eliminata da un altro dispositivo. L'elenco delle cartelle si aggiorna al prossimo giro.",
                folder.map(|f| format!("\"{f}\"")).unwrap_or_default()
            ),
            Some(Action::Retry),
        ),
        Kind::Server => (
            "Il server ha risposto con un errore",
            format!("{server} ha rifiutato un comando o ha dato una risposta che Sail non riconosce. Spesso è un problema temporaneo del provider; se continua, il messaggio tecnico qui sotto aiuta a capire la causa."),
            Some(Action::Retry),
        ),
        Kind::Local => (
            "Errore della cache locale",
            "Il database locale di Sail non ha accettato una scrittura (disco pieno o file danneggiato). Se si ripete, svuota la cache in Impostazioni → Sincronizzazione: i messaggi verranno scaricati di nuovo.".into(),
            None,
        ),
        Kind::Unknown => ("Errore di sincronizzazione", "Sail riprova da solo al prossimo giro. Se continua, il messaggio tecnico qui sotto e il log aiutano a capire la causa.".into(), Some(Action::Retry)),
    };
    (t.to_string(), h, a)
}

/// Breve etichetta per la barra laterale.
pub fn short(kind: Kind) -> &'static str {
    match kind {
        Kind::Google => "accesso Google",
        Kind::Auth | Kind::Credentials => "accesso",
        Kind::Dns | Kind::Network => "connessione",
        Kind::Timeout => "timeout",
        Kind::Certificate => "certificato",
        Kind::Quota => "casella piena",
        Kind::Limit => "limite del server",
        Kind::Folder => "cartella",
        Kind::Server => "server",
        Kind::Local => "cache",
        Kind::Unknown => "errore",
    }
}

/// Costruisce l'errore da mostrare. `prev` è l'errore precedente dello stesso account:
/// se è dello stesso tipo, si continua la serie (data di inizio e numero di tentativi).
pub fn build(account: &str, host: &str, f: Failure, took_ms: u64, now: i64, prev: Option<&SyncError>) -> SyncError {
    let kind = classify(&f.msg);
    let (title, hint, action) = explain(kind, host, f.folder.as_deref());
    let (since, count) = match prev {
        Some(p) if p.kind == kind => (p.since, p.count + 1),
        _ => (now, 1),
    };
    SyncError {
        account: account.to_string(),
        folder: f.folder,
        stage: f.stage.to_string(),
        kind,
        title,
        hint,
        action,
        detail: one_line(&f.msg),
        since,
        at: now,
        count,
        took_ms,
    }
}

/// Messaggio su una riga sola, senza spazi ripetuti (le risposte JSON vanno a capo).
pub fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifica_errori_tipici() {
        let cases = [
            ("Sessione Google scaduta, ricollega l'account. Dettagli: Google ha rifiutato la richiesta di token (400 Bad Request): invalid_grant", Kind::Google),
            ("Accesso IMAP rifiutato: No Response: [AUTHENTICATIONFAILED] Authentication failed.", Kind::Auth),
            ("Connessione IMAP a imap.example.com non riuscita: failed to lookup address information: nodename nor servname provided, or not known", Kind::Dns),
            ("Connessione IMAP a imap.example.com non riuscita: Operation timed out (os error 60)", Kind::Timeout),
            ("connection closed gracefully", Kind::Network),
            ("Connection Lost", Kind::Network),
            ("Connessione IMAP a mail.example.com non riuscita: TLS handshake error: certificate has expired", Kind::Certificate),
            ("No Response: [OVERQUOTA] Quota exceeded", Kind::Quota),
            ("No Response: [ALERT] Too many simultaneous connections. (Failure)", Kind::Limit),
            ("No Response: [NONEXISTENT] Unknown Mailbox: Vecchia (Failure)", Kind::Folder),
            ("Bad Response: Command Argument Error. 11", Kind::Server),
            ("Errore della cache locale: database is locked", Kind::Local),
            ("qualcosa di strano", Kind::Unknown),
        ];
        for (msg, kind) in cases {
            assert_eq!(classify(msg), kind, "{msg}");
        }
    }

    #[test]
    fn serie_dello_stesso_tipo() {
        let a = build("a@b.c", "imap.b.c", Failure::new("accesso", None, "Connection Lost".into()), 10, 100, None);
        let b = build("a@b.c", "imap.b.c", Failure::new("accesso", None, "connection reset by peer".into()), 10, 200, Some(&a));
        assert_eq!((b.since, b.count), (100, 2));
        let c = build("a@b.c", "imap.b.c", Failure::new("accesso", None, "invalid_grant".into()), 10, 300, Some(&b));
        assert_eq!((c.since, c.count), (300, 1));
    }

    #[test]
    fn dettaglio_su_una_riga() {
        assert_eq!(one_line("a {\n  \"error\": \"x\"\n}"), "a { \"error\": \"x\" }");
    }
}
