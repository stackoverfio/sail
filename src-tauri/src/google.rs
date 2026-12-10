//! Accesso con Google (OAuth 2.0 per app desktop): PKCE + redirect su 127.0.0.1.
//!
//! Flusso: apriamo il browser sulla pagina di consenso di Google, un piccolo
//! server locale riceve il codice, lo scambiamo con access + refresh token.
//! Il refresh token resta nel Portachiavi; l'access token (1 ora) si rinnova da solo.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use reqwest::Url;
use serde::Deserialize;
use sha2::{Digest, Sha256};

const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const USERINFO_URL: &str = "https://openidconnect.googleapis.com/v1/userinfo";
/// mail.google.com dà accesso completo a IMAP e SMTP di Gmail.
const SCOPES: &str = "https://mail.google.com/ openid email profile";
const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    expires_in: Option<u64>,
    refresh_token: Option<String>,
}

#[derive(Deserialize)]
struct UserInfo {
    email: String,
    name: Option<String>,
}

pub struct Tokens {
    pub access_token: String,
    pub expires_at: Instant,
    pub refresh_token: Option<String>,
}

pub struct SignIn {
    pub tokens: Tokens,
    pub email: String,
    pub name: String,
}

fn random_string(len: usize) -> Result<String, String> {
    let mut buf = vec![0u8; len];
    getrandom::getrandom(&mut buf).map_err(|e| e.to_string())?;
    Ok(URL_SAFE_NO_PAD.encode(buf))
}

fn tokens_from(r: TokenResponse) -> Tokens {
    // Margine di 60 s per non usare un token in scadenza.
    let secs = r.expires_in.unwrap_or(3600).saturating_sub(60);
    Tokens {
        access_token: r.access_token,
        expires_at: Instant::now() + Duration::from_secs(secs),
        refresh_token: r.refresh_token,
    }
}

fn post_token(params: &[(&str, &str)]) -> Result<TokenResponse, String> {
    let resp = reqwest::blocking::Client::new()
        .post(TOKEN_URL)
        .form(params)
        .send()
        .map_err(|e| format!("Richiesta a Google non riuscita: {e}"))?;
    let status = resp.status();
    let body = resp.text().map_err(|e| e.to_string())?;
    if !status.is_success() {
        // Google risponde con {"error": "...", "error_description": "..."}: si tiene su una riga.
        let why = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| {
                let code = v.get("error")?.as_str()?.to_string();
                let desc = v.get("error_description").and_then(|d| d.as_str()).unwrap_or_default();
                Some(if desc.is_empty() { code } else { format!("{code}: {desc}") })
            })
            .unwrap_or_else(|| crate::syncerr::one_line(&body));
        return Err(format!("Google ha rifiutato la richiesta di token ({status}): {why}"));
    }
    serde_json::from_str(&body).map_err(|e| format!("Risposta di Google non valida: {e}"))
}

/// Login completo. `open_browser` riceve l'URL della pagina di consenso.
pub fn sign_in(
    client_id: &str,
    client_secret: &str,
    open_browser: impl FnOnce(&str) -> Result<(), String>,
) -> Result<SignIn, String> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let redirect_uri = format!("http://127.0.0.1:{}", listener.local_addr().map_err(|e| e.to_string())?.port());

    let verifier = random_string(48)?;
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let state = random_string(16)?;

    let url = Url::parse_with_params(
        AUTH_URL,
        &[
            ("client_id", client_id),
            ("redirect_uri", redirect_uri.as_str()),
            ("response_type", "code"),
            ("scope", SCOPES),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("state", state.as_str()),
            ("access_type", "offline"),
            ("prompt", "consent"),
        ],
    )
    .map_err(|e| e.to_string())?;
    open_browser(url.as_str())?;

    let code = wait_for_code(&listener, &state)?;

    let tokens = tokens_from(post_token(&[
        ("code", code.as_str()),
        ("client_id", client_id),
        ("client_secret", client_secret),
        ("redirect_uri", redirect_uri.as_str()),
        ("grant_type", "authorization_code"),
        ("code_verifier", verifier.as_str()),
    ])?);
    if tokens.refresh_token.is_none() {
        return Err("Google non ha restituito un refresh token: riprova l'accesso".into());
    }

    let info: UserInfo = reqwest::blocking::Client::new()
        .get(USERINFO_URL)
        .bearer_auth(&tokens.access_token)
        .send()
        .and_then(|r| r.error_for_status())
        .and_then(|r| r.json())
        .map_err(|e| format!("Impossibile leggere l'indirizzo dell'account Google: {e}"))?;

    Ok(SignIn { email: info.email, name: info.name.unwrap_or_default(), tokens })
}

pub fn refresh(client_id: &str, client_secret: &str, refresh_token: &str) -> Result<Tokens, String> {
    post_token(&[
        ("client_id", client_id),
        ("client_secret", client_secret),
        ("refresh_token", refresh_token),
        ("grant_type", "refresh_token"),
    ])
    .map(tokens_from)
    .map_err(|e| {
        // Solo un rifiuto del refresh token vuol dire sessione scaduta: un errore di rete no.
        if e.contains("invalid_grant") {
            format!("Sessione Google scaduta, ricollega l'account. Dettagli: {e}")
        } else {
            e
        }
    })
}

/// Aspetta la richiesta GET con `?code=...&state=...` che Google manda al redirect.
fn wait_for_code(listener: &TcpListener, expected_state: &str) -> Result<String, String> {
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let deadline = Instant::now() + LOGIN_TIMEOUT;
    loop {
        if Instant::now() > deadline {
            return Err("Tempo scaduto: l'accesso con Google non è stato completato".into());
        }
        let (mut stream, _) = match listener.accept() {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(150));
                continue;
            }
            Err(e) => return Err(e.to_string()),
        };
        stream.set_nonblocking(false).ok();
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
        let mut buf = [0u8; 8192];
        let n = stream.read(&mut buf).unwrap_or(0);
        let req = String::from_utf8_lossy(&buf[..n]);
        let path = req.split_whitespace().nth(1).unwrap_or("/");
        let Ok(url) = Url::parse(&format!("http://127.0.0.1{path}")) else { continue };
        let get = |k: &str| url.query_pairs().find(|(key, _)| key == k).map(|(_, v)| v.into_owned());

        // Richieste estranee (es. /favicon.ico): ignorale.
        if get("code").is_none() && get("error").is_none() {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
            continue;
        }
        let ok = get("error").is_none() && get("state").as_deref() == Some(expected_state);
        let page = if ok {
            "<h2>Accesso completato</h2><p>Puoi chiudere questa scheda e tornare a Sail.</p>"
        } else {
            "<h2>Accesso non riuscito</h2><p>Torna a Sail e riprova.</p>"
        };
        let html = format!(
            "<!doctype html><meta charset=utf-8><body style=\"font-family:-apple-system,sans-serif;text-align:center;padding-top:80px\">{page}</body>"
        );
        let _ = stream.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
                html.len()
            )
            .as_bytes(),
        );
        if let Some(e) = get("error") {
            return Err(format!("Accesso con Google annullato ({e})"));
        }
        if !ok {
            return Err("Risposta di Google non valida (state diverso)".into());
        }
        return get("code").ok_or_else(|| "Codice mancante nella risposta di Google".into());
    }
}
