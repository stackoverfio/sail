//! Log diagnostico in un file di testo: connessioni, accessi ed errori IMAP/SMTP.
//! Mai password o token. macOS: ~/Library/Logs/Sail/sail.log; altrove nella cartella dati.

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

static PATH: OnceLock<PathBuf> = OnceLock::new();
static LOCK: Mutex<()> = Mutex::new(());
const MAX_BYTES: u64 = 5 * 1024 * 1024;

pub fn init(data_dir: &std::path::Path) {
    let dir = std::env::var_os("HOME")
        .filter(|_| cfg!(target_os = "macos"))
        .map(|h| PathBuf::from(h).join("Library/Logs/Sail"))
        .unwrap_or_else(|| data_dir.join("logs"));
    let _ = std::fs::create_dir_all(&dir);
    let _ = PATH.set(dir.join("sail.log"));
}

pub fn path() -> Option<PathBuf> {
    PATH.get().cloned()
}

/// Data e ora UTC attuali, leggibili.
fn now() -> String {
    utc(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0))
}

/// Timestamp Unix in data e ora UTC leggibili, senza dipendenze esterne.
pub fn utc(secs: i64) -> String {
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // Algoritmo "civil from days" (Howard Hinnant).
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC", rem / 3600, rem % 3600 / 60, rem % 60)
}

pub fn write(msg: &str) {
    let Some(path) = PATH.get() else { return };
    let _g = LOCK.lock();
    if std::fs::metadata(path).map(|m| m.len() > MAX_BYTES).unwrap_or(false) {
        let _ = std::fs::rename(path, path.with_extension("log.1"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let thread = std::thread::current();
        let _ = writeln!(f, "{} [{}] {msg}", now(), thread.name().unwrap_or("bg"));
    }
}

#[macro_export]
macro_rules! slog {
    ($($t:tt)*) => { $crate::log::write(&format!($($t)*)) };
}
