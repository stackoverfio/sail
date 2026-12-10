//! Impostazioni dell'app, salvate in settings.json nella cartella di configurazione.
//! Ogni campo ha un default, così i file vecchi restano compatibili.

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Signature {
    pub id: String,
    pub name: String,
    pub html: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Template {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub subject: String,
    pub html: String,
}

/// Cartella smart: una ricerca salvata, mostrata nella barra laterale.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct SmartFolder {
    pub id: String,
    pub name: String,
    pub query: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Settings {
    // Generale
    pub unified_inbox: bool,
    pub threads: bool,
    pub mark_read_on_open: bool,
    /// "next" = apri il messaggio successivo dopo archivia/elimina, "list" = torna alla lista
    pub after_action: String,
    pub confirm_delete: bool,
    pub load_remote_images: bool,

    // Smart Inbox
    pub smart_inbox: bool,
    pub smart_notifications: bool,
    pub smart_newsletters: bool,
    pub collapse_newsletters: bool,

    // Notifiche
    pub notifications: bool,
    pub notify_people_only: bool,
    pub notification_sound: bool,
    pub badge_count: bool,

    // Aspetto
    /// system | light | dark
    pub theme: String,
    /// comfortable | compact
    pub density: String,
    pub font_size: u32,
    pub show_avatars: bool,
    pub accent: String,
    /// Vista elenco posta: classic (più righe) | compact (una riga)
    pub list_view: String,
    /// Righe di anteprima del testo nella vista classica (0 = nascoste)
    pub preview_lines: u32,
    /// Avatar: everywhere | list | viewer | none
    pub avatars: String,
    /// Codice colore per gli account nelle viste unificate
    pub color_coding: bool,
    /// Account esclusi dall'inbox unificata
    pub unified_hidden: Vec<String>,

    // Composer e firme
    pub undo_send_seconds: u32,
    pub reply_quote: bool,
    pub signatures: Vec<Signature>,
    /// email account -> id della firma predefinita
    pub default_signature: HashMap<String, String>,
    /// email account -> nome mittente personalizzato
    pub sender_names: HashMap<String, String>,

    // Scorciatoie
    pub shortcuts: bool,

    // Sincronizzazione
    pub sync_interval_seconds: u64,
    pub initial_sync_count: u32,
    pub sync_all_folders: bool,

    // Barra laterale
    /// Voci fissate nella barra laterale, sotto la Posta in arrivo:
    /// "role:<ruolo>" (cartella unificata) oppure "f:<account>|<cartella>".
    pub sidebar_favorites: Vec<String>,
    /// Numero di non lette accanto alle cartelle: "inbox" | "all" | "none".
    pub sidebar_badges: String,
    pub smart_folders: Vec<SmartFolder>,

    // Smart Inbox
    /// Gatekeeper: i mittenti mai visti finiscono in attesa di approvazione.
    pub gatekeeper: bool,

    // Lista
    /// Azioni a scorrimento (due dita sul trackpad): done | archive | trash | pin | snooze | read | none
    pub swipe_left: String,
    pub swipe_right: String,

    // Composer
    pub templates: Vec<Template>,
    pub draft_autosave: bool,

    // Server MCP (`sail --mcp`), per gli assistenti AI come Claude Desktop
    pub mcp_enabled: bool,
    /// Consente anche la creazione di bozze (mai l'invio).
    pub mcp_write: bool,
    /// Account che il server MCP non vede.
    pub mcp_excluded: Vec<String>,
    /// Token che il client deve passare in SAIL_MCP_TOKEN. Si cambia solo con `mcp_token`.
    pub mcp_token: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            unified_inbox: true,
            threads: true,
            mark_read_on_open: true,
            after_action: "next".into(),
            confirm_delete: false,
            load_remote_images: true,
            smart_inbox: true,
            smart_notifications: true,
            smart_newsletters: true,
            collapse_newsletters: false,
            notifications: true,
            notify_people_only: true,
            notification_sound: true,
            badge_count: true,
            theme: "system".into(),
            density: "comfortable".into(),
            font_size: 13,
            show_avatars: true,
            accent: "#42a8f5".into(),
            list_view: "classic".into(),
            preview_lines: 1,
            avatars: String::new(),
            color_coding: true,
            unified_hidden: vec![],
            undo_send_seconds: 5,
            reply_quote: true,
            signatures: vec![],
            default_signature: HashMap::new(),
            sender_names: HashMap::new(),
            shortcuts: true,
            sync_interval_seconds: 60,
            initial_sync_count: 300,
            sync_all_folders: false,
            sidebar_favorites: vec!["role:flagged".into(), "role:sent".into(), "role:drafts".into(), "role:junk".into()],
            sidebar_badges: "inbox".into(),
            smart_folders: vec![],
            gatekeeper: false,
            swipe_left: "done".into(),
            swipe_right: "pin".into(),
            templates: vec![],
            draft_autosave: true,
            mcp_enabled: false,
            mcp_write: false,
            mcp_excluded: vec![],
            mcp_token: String::new(),
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Self {
        let mut s: Settings = std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        // Chi aveva le voci fissate di prima trova anche Spam.
        if s.sidebar_favorites == ["role:flagged", "role:sent", "role:drafts"] {
            s.sidebar_favorites.push("role:junk".into());
        }
        // "Mostra avatar" sì/no diventa una scelta a quattro voci.
        if s.avatars.is_empty() {
            s.avatars = if s.show_avatars { "everywhere" } else { "none" }.into();
        }
        s.preview_lines = s.preview_lines.min(4);
        // Il colore predefinito è l'azzurro dell'icona di Sail.
        if s.accent == "#2563eb" || s.accent == "#007cff" {
            s.accent = "#42a8f5".into();
        }
        s
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(path, json).map_err(|e| e.to_string())
    }
}
