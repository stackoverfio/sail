//! Posta in tempo reale con IMAP IDLE: una connessione per account resta in ascolto
//! sulla Posta in arrivo e, appena il server segnala una novità, avvia la sincronizzazione.
//! Il controllo periodico resta come rete di sicurezza.

use std::time::Duration;

use crate::mail;
use crate::state::Shared;

/// Avvia il thread IDLE per gli account che non ce l'hanno ancora.
pub fn ensure(st: &Shared) {
    let accounts: Vec<String> = st.accounts.lock().unwrap().iter().map(|a| a.email.clone()).collect();
    let mut running = st.idle_running.lock().unwrap();
    for email in accounts {
        if running.insert(email.clone()) {
            let st = st.clone();
            std::thread::spawn(move || watch(st, email));
        }
    }
}

fn watch(st: Shared, email: String) {
    let mut backoff = 5u64;
    loop {
        // Account rimosso: il thread si ferma.
        let Ok(cfg) = st.account(&email) else { break };
        let result = (|| -> Result<(), String> {
            let cred = st.credential(&cfg)?;
            let mut s = mail::connect_retry(&cfg, &cred)?;
            s.select("INBOX").map_err(|e| e.to_string())?;
            backoff = 5;
            // Si rinnova ogni 9 minuti: i server chiudono gli IDLE lunghi e i token Google scadono.
            for _ in 0..5 {
                if st.account(&email).is_err() {
                    return Ok(());
                }
                let idle = s.idle().map_err(|e| e.to_string())?;
                match idle.wait_with_timeout(Duration::from_secs(9 * 60)) {
                    Ok(imap::extensions::idle::WaitOutcome::MailboxChanged) => st.request_sync(),
                    Ok(imap::extensions::idle::WaitOutcome::TimedOut) => {}
                    Err(e) => return Err(e.to_string()),
                }
            }
            let _ = s.logout();
            Ok(())
        })();
        if let Err(e) = &result {
            crate::slog!("IDLE {email} ERRORE: {e} (riprovo tra {backoff}s)");
            std::thread::sleep(Duration::from_secs(backoff));
            backoff = (backoff * 2).min(300);
        }
    }
    st.idle_running.lock().unwrap().remove(&email);
}
