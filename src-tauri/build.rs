//! Incorpora nell'app il client OAuth di Google, letto da `google_oauth.json`
//! (il file JSON scaricato da Google Cloud Console, formato {"installed": {...}}).
//! In alternativa: variabili d'ambiente SAIL_GOOGLE_CLIENT_ID / SAIL_GOOGLE_CLIENT_SECRET.
//! Il file è in .gitignore: le credenziali non finiscono nel repository.

fn main() {
    println!("cargo:rerun-if-changed=google_oauth.json");
    println!("cargo:rerun-if-env-changed=SAIL_GOOGLE_CLIENT_ID");
    println!("cargo:rerun-if-env-changed=SAIL_GOOGLE_CLIENT_SECRET");

    let mut id = std::env::var("SAIL_GOOGLE_CLIENT_ID").unwrap_or_default();
    let mut secret = std::env::var("SAIL_GOOGLE_CLIENT_SECRET").unwrap_or_default();
    if let Ok(text) = std::fs::read_to_string("google_oauth.json") {
        let v: serde_json::Value = serde_json::from_str(&text)
            .expect("google_oauth.json non è un JSON valido");
        let c = v.get("installed").or_else(|| v.get("web")).unwrap_or(&v);
        if let Some(s) = c.get("client_id").and_then(|x| x.as_str()) {
            id = s.to_string();
        }
        if let Some(s) = c.get("client_secret").and_then(|x| x.as_str()) {
            secret = s.to_string();
        }
    }
    println!("cargo:rustc-env=SAIL_GOOGLE_CLIENT_ID={id}");
    println!("cargo:rustc-env=SAIL_GOOGLE_CLIENT_SECRET={secret}");

    tauri_build::build()
}
