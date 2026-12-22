# Sail

Client di posta desktop in **Rust + Tauri 2**: un "core" in Rust che gestisce la posta e un'interfaccia web.
Usa solo protocolli standard (IMAP, SMTP, OAuth 2.0), senza server di terze parti tra te e la tua posta.

## Download

| Sistema | Ultima versione |
| --- | --- |
| macOS (Apple Silicon e Intel) | [Sail-macOS.dmg](https://github.com/stackoverfio/sail/releases/latest/download/Sail-macOS.dmg) |
| Windows 10/11 (64 bit) | [Sail-Windows-setup.exe](https://github.com/stackoverfio/sail/releases/latest/download/Sail-Windows-setup.exe) |

Tutte le versioni sono nelle [Release](https://github.com/stackoverfio/sail/releases). Una volta installato,
Sail si aggiorna da solo.

Su macOS l'app non è notarizzata da Apple: al primo avvio fai clic destro su Sail → **Apri**. Se macOS
dice che l'app è danneggiata, lancia `xattr -dr com.apple.quarantine /Applications/Sail.app` nel Terminale.
Su Windows, se compare SmartScreen, scegli **Ulteriori informazioni** → **Esegui comunque**.

## Avvio

```bash
cd src-tauri
cargo run
```

Al primo avvio scegli il provider e inserisci email e **password per le app**
(Gmail: myaccount.google.com/apppasswords, con la verifica in due passaggi attiva; iCloud: account.apple.com).
La password è salvata nel Portachiavi di macOS, la configurazione in
`~/Library/Application Support/dev.andrea.sail/accounts.json`.

## Accesso con Google (Gmail via OAuth)

Il pulsante **Accedi con Google** usa OAuth 2.0 (PKCE + redirect su 127.0.0.1) e poi IMAP/SMTP con XOAUTH2:
niente password per le app. Il refresh token resta nel Portachiavi e l'access token si rinnova da solo.

Le versioni pubblicate non contengono un client OAuth: al primo accesso con Google l'app mostra un wizard
per creare il proprio client "App desktop" in Google Cloud e caricarne il file JSON (circa 5 minuti).
In alternativa basta una password per le app.

Per una build personale si può incorporare il proprio client: salva il JSON scaricato come
`src-tauri/google_oauth.json` (è in .gitignore), oppure usa le variabili d'ambiente
`SAIL_GOOGLE_CLIENT_ID` e `SAIL_GOOGLE_CLIENT_SECRET`, e ricompila.

Con l'app in modalità "Test", Google fa scadere il refresh token dopo 7 giorni: basterà rifare l'accesso.
Le etichette Gmail compaiono come cartelle (Gmail le espone così via IMAP).

## Aggiornamenti

Sail controlla all'avvio, e ogni 6 ore, le Release di questo repository (`latest.json` firmato) e propone
"Installa e riavvia". Per pubblicare una versione: `scripts/release.sh 0.2.0`, che crea il tag; il workflow
*Release* compila e pubblica installer e aggiornamenti. Serve il secret `TAURI_SIGNING_PRIVATE_KEY`
(chiave privata dell'updater; la pubblica è in `tauri.conf.json`).

## Cosa fa

- Più account: Gmail con accesso Google (OAuth) oppure IMAP/SMTP con password per le app; Posta in arrivo unificata
- Cache SQLite locale e sincronizzazione in background, con **IMAP IDLE**: la posta nuova arriva subito, non ogni 60 secondi
- Conversazioni (thread), lista paginata senza limite (100 alla volta, il resto si carica scorrendo)
- **Ricerca** nel testo dei messaggi, in locale e sul server (Gmail `X-GM-RAW`, altrimenti `TEXT`), con operatori
  `from:` `to:` `subject:` `is:unread` `is:pinned` `has:attachment` e "frasi"; ★ salva la ricerca come **cartella smart**
- **Smart Inbox**: Fissate, Mittenti prioritari, Persone, Notifiche, Newsletter; **Gatekeeper** per i nuovi mittenti
  (spento di default, Impostazioni → Smart Inbox); conversazioni silenziate; mittenti bloccati nel Cestino
- **Lista**: selezione multipla (⌘/⇧ clic, ⌘A), **Fissa**, **Posticipa**, **Fatto** (letta e archiviata),
  azioni a scorrimento col trackpad (configurabili), trascinamento sulle cartelle della barra laterale
- **Lettura**: anteprima degli allegati (immagini, PDF, testo), stampa, disiscrizione dalle newsletter
  (one-click RFC 8058, mailto o link), testo citato compresso
- **Composer** HTML: bozze salvate da sole sul server, invio programmato, promemoria se non rispondono (follow-up),
  modelli, suggerimento dei contatti, firme, allegati
- **Barra laterale**: voci fissate riordinabili trascinandole, Posticipati, Programmati, cartelle smart
- **Notifiche** con Archivia, Segna come letto e Rispondi
- Scorciatoie: `c` scrivi, `j`/`k` su/giù, `e` fatto, `h` posticipa, `p` fissa, `m` silenzia, `#` elimina,
  `u` non letto, `r` rispondi, `⌘P` stampa, `⌘↵` invia
- **Server MCP** per gli assistenti AI (Claude Desktop e altri): ricerca e lettura della posta, bozze su richiesta

## Server MCP

`sail --mcp` avvia un server [MCP](https://modelcontextprotocol.io) su stdin/stdout, senza finestra. Legge la
stessa cache SQLite dell'app, quindi ricerche e letture non aprono connessioni IMAP (solo se il corpo di un
messaggio non è ancora in cache lo scarica una volta, e per salvare una bozza).

Si attiva in **Impostazioni → MCP**: interruttore, permessi (sola lettura oppure lettura e bozze), account
visibili e token. La stessa pagina mostra la configurazione da incollare in Claude Desktop, per esempio su macOS:

```json
{
  "mcpServers": {
    "sail": {
      "command": "/Applications/Sail.app/Contents/MacOS/sail",
      "args": ["--mcp"],
      "env": { "SAIL_MCP_TOKEN": "sail_..." }
    }
  }
}
```

Strumenti: `list_accounts`, `list_folders`, `search_messages` (stessi operatori della ricerca di Sail, più
filtri per data), `get_message`, `get_thread`, `unread_summary` e, se consentito, `create_draft`. Nessuno
strumento invia posta: le bozze si rivedono e si inviano da Sail.

Senza il token giusto in `SAIL_MCP_TOKEN` il server rifiuta ogni richiesta; impostazioni, account esclusi e token
si rileggono a ogni richiesta, quindi "Rigenera" o l'interruttore valgono subito. Con il trasporto stdio il token
serve a revocare l'accesso e a evitare letture da client configurati per errore, non a fermare un programma che
gira già con il tuo utente (potrebbe leggere anche la configurazione del client). Ogni chiamata finisce in
`sail.log`, senza il testo delle bozze.

## Configurazione su più dispositivi

**Impostazioni → Dispositivi** salva la configurazione cifrata nella cartella `Sail Sync` della casella principale
(nascosta in Sail, visibile negli altri client). Su un dispositivo nuovo bastano l'indirizzo principale, la sua
password e la passphrase generata da Sail, da scrivere o, su iPhone, da inquadrare con un QR. Nessun server oltre
alla tua casella.

- **Si sincronizza**: account (server, password per le app, accessi Google e client OAuth), firme, modelli, nomi
  mittente, cartelle smart, barra laterale, mittenti bloccati e prioritari, conversazioni silenziate e posticipate,
  preferenze
- **Resta sul dispositivo**: invii programmati e follow-up (partirebbero due volte), server MCP, spaziatura e
  dimensione del testo, cache della posta
- **Conflitti**: per ogni voce vince la modifica più recente; le firme si confrontano una per una
- **Cifratura**: XChaCha20-Poly1305, chiave derivata con HKDF-SHA256 da una passphrase casuale di 115 bit, che sta nel
  Portachiavi. Chi entra nella casella non legge la configurazione, ma può cancellarla: un dispositivo attivo la ricrea
- Chi ha la passphrase e accesso alla casella legge anche le password degli altri account. Se perdi un dispositivo,
  cambia la passphrase **e** le password per le app

Le prove tra due dispositivi (`cargo test -- --ignored`) richiedono un server IMAP di test in `SAIL_TEST_IMAP`,
vedi `src-tauri/src/profile/tests.rs`.

## Limiti

- OAuth solo per Google (Outlook.com non funziona ancora)
- Posticipa, invio programmato e follow-up sono gestiti da Sail: funzionano quando l'app è aperta
- Niente calendario, condivisione delle conversazioni o funzioni di team

## Struttura

- `src-tauri/src/mail.rs`: core di posta (IMAP, SMTP, parsing MIME, Smart Inbox)
- `src-tauri/src/google.rs`: accesso con Google (OAuth 2.0, PKCE, rinnovo token)
- `src-tauri/src/main.rs`: comandi Tauri che l'interfaccia chiama
- `src-tauri/src/features.rs`: ricerca, Gatekeeper, bozze, invio programmato, disiscrizione, stampa, notifiche
- `src-tauri/src/profile.rs`: configurazione cifrata condivisa tra i dispositivi
- `src-tauri/src/mcp.rs`: server MCP (`sail --mcp`)
- `src-tauri/src/idle.rs`: IMAP IDLE per la posta in arrivo in tempo reale
- `src-tauri/src/db.rs`, `sync.rs`: cache SQLite e sincronizzazione
- `src/`: interfaccia (HTML, CSS, JavaScript)

## Barra laterale

Posta in arrivo unificata (la freccia mostra i singoli account),
le voci fissate (di default Contrassegnate, Inviate, Bozze, Spam), la sezione **Cartelle** con Archivio,
Spam, Cestino e le cartelle di ogni account, **Altro…** per fissare altre cartelle (⌘ clic per più
di una) e **Recenti**. Clic destro su una voce: sposta nella/rimuovi dalla barra laterale, riordina,
segna tutto come letto.
