use super::*;

const PASS: &str = "0123456789ABCDEFGHJKMNP";

fn pass() -> String {
    format!("{PASS}{}", check_char(PASS))
}

fn entry(v: Value, t: i64) -> Entry {
    Entry { v: Some(v), t }
}

#[test]
fn passphrase_generata_e_ridigitata() {
    let p = new_passphrase().unwrap();
    assert_eq!(p.len(), PASS_LEN);
    assert_eq!(parse_passphrase(&pretty(&p)).unwrap(), p);
    let mine = pass();
    assert_eq!(parse_passphrase(&format!(" {} ", mine.to_lowercase().replace('0', "o").replace('1', "l"))).unwrap(), mine);
    assert!(parse_passphrase(&mine[1..]).is_err());
    assert!(parse_passphrase("").is_err());
    assert!(parse_passphrase("àààààààààààà").is_err());
}

#[test]
fn cifratura() {
    let mut m = Map::new();
    m.insert("setting/theme".into(), entry(json!("dark"), 5));
    let blob = seal(&pass(), 7, &m).unwrap();
    assert_eq!(generation_of(&blob), 7);
    assert_eq!(open(&pass(), &blob).unwrap(), m);
    assert!(open("ALTRA", &blob).is_none());
    // Ogni byte è autenticato, intestazione compresa.
    for i in [0, 10, 20, 40, HEAD, blob.len() - 1] {
        let mut bad = blob.clone();
        bad[i] ^= 1;
        assert!(open(&pass(), &bad).is_none(), "byte {i}");
    }
    assert!(open(&pass(), &blob[..HEAD - 1]).is_none());
    assert_ne!(blob, seal(&pass(), 7, &m).unwrap());
}

#[test]
fn il_messaggio_si_rilegge() {
    let blob = seal(&pass(), 1, &Map::new()).unwrap();
    let raw = message("a@example.com", blob.clone()).unwrap();
    assert_eq!(blob_in(&raw).unwrap(), blob);
    assert!(blob_in(b"Subject: ciao\r\n\r\ntesto").is_none());
}

#[test]
fn vince_la_modifica_piu_recente_in_qualsiasi_ordine() {
    let mut a = Map::new();
    a.insert("setting/theme".into(), entry(json!("dark"), 10));
    a.insert("senders/x@x.it".into(), Entry { v: None, t: 30 });
    a.insert("setting/accent".into(), entry(json!("#111111"), 5));
    let mut b = Map::new();
    b.insert("setting/theme".into(), entry(json!("light"), 20));
    b.insert("senders/x@x.it".into(), entry(json!("blocked"), 20));
    b.insert("setting/accent".into(), entry(json!("#222222"), 5));
    let (mut ab, mut ba) = (a.clone(), b.clone());
    merge(&mut ab, b);
    merge(&mut ba, a);
    assert_eq!(ab, ba);
    assert_eq!(ab["setting/theme"].v, Some(json!("light")));
    assert_eq!(ab["senders/x@x.it"].v, None);
}

#[test]
fn le_voci_sconosciute_restano_e_non_sembrano_modifiche() {
    let mut m = Map::new();
    m.insert("setting/del_futuro".into(), entry(json!(1), 1));
    m.insert("gruppo_nuovo/x".into(), entry(json!(1), 1));
    m.insert("signatures/s".into(), entry(json!({ "id": "s", "name": "A", "html": "a", "nuovo": 7 }), 1));
    let mut local = Local::new();
    local.insert("signatures/s".into(), json!({ "id": "s", "name": "A", "html": "a" }));
    let before = m.clone();
    assert!(!stamp_changes(&mut m, &local, 100, |_| true));
    assert_eq!(m, before);
    // Una modifica vera conserva i campi che questa versione non conosce.
    local.insert("signatures/s".into(), json!({ "id": "s", "name": "B", "html": "a" }));
    assert!(stamp_changes(&mut m, &local, 100, |_| true));
    assert_eq!(m["signatures/s"], entry(json!({ "id": "s", "name": "B", "html": "a", "nuovo": 7 }), 100));
}

#[test]
fn eliminazioni() {
    let mut m = Map::new();
    let acc = json!({ "secret": "x", "config": { "email": "b@x.it", "name": "", "username": "b", "imap_host": "h", "imap_port": 1, "smtp_host": "h", "smtp_port": 1 } });
    m.insert("account/b@x.it".into(), entry(acc, 1));
    m.insert("signatures/s".into(), entry(json!({ "id": "s", "name": "A", "html": "a" }), 1));
    // Valori locali non affidabili (file ricreato): nessuna eliminazione.
    assert!(!stamp_changes(&mut m, &Local::new(), 50, |_| false));
    assert!(stamp_changes(&mut m, &Local::new(), 50, |_| true));
    assert_eq!(m["signatures/s"], Entry { v: None, t: 50 });
    // Un account sparito non è un'eliminazione.
    assert!(m["account/b@x.it"].v.is_some());
}

#[test]
fn le_impostazioni_locali_non_escono() {
    for k in LOCAL_SETTINGS {
        assert!(normalize(&format!("setting/{k}"), &json!("x")).is_none());
        // Se il campo cambia nome, l'esclusione non deve saltare in silenzio.
        assert!(serde_json::to_value(Settings::default()).unwrap().get(k).is_some(), "{k}");
    }
}

// ---------------------------------------------------------------- giro completo su un server IMAP vero

/// Dispositivo di prova: cartella propria, stesso server.
/// Serve un IMAP con TLS su SAIL_TEST_IMAP (host:porta) che accetti gli utenti
/// `<nome>@example.com` con password "segreta" e una casella vuota per ogni utente.
fn device() -> AppState {
    let mut id = [0u8; 8];
    getrandom::getrandom(&mut id).unwrap();
    let dir = std::env::temp_dir().join(format!("sail-profilo-{:x}", u64::from_be_bytes(id)));
    AppState::new(dir).unwrap()
}

fn user(name: &str) -> String {
    let mut id = [0u8; 4];
    getrandom::getrandom(&mut id).unwrap();
    format!("{name}{:x}@example.com", u32::from_be_bytes(id))
}

fn add(st: &AppState, email: &str) {
    let server = std::env::var("SAIL_TEST_IMAP").expect("SAIL_TEST_IMAP");
    let (host, port) = server.split_once(':').unwrap();
    st.store_secret(email, "segreta").unwrap();
    st.upsert_account(AccountConfig {
        email: email.into(),
        name: "Anna".into(),
        username: email.into(),
        imap_host: host.into(),
        imap_port: port.parse().unwrap(),
        smtp_host: host.into(),
        smtp_port: 465,
        auth: "password".into(),
        oauth_client_id: None,
        oauth_client_secret: None,
        color: None,
        title: None,
    })
    .unwrap();
}

fn passphrase(st: &AppState) -> String {
    st.secret(SECRET).unwrap().unwrap()
}

fn round(st: &AppState) -> usize {
    let _g = st.profile_lock.lock().unwrap();
    run_recorded(st, &read_config(st).unwrap()).unwrap()
}

fn sign(st: &AppState, id: &str, html: &str) {
    let mut s = st.settings.lock().unwrap();
    s.signatures.retain(|x| x.id != id);
    s.signatures.push(Signature { id: id.into(), name: id.into(), html: html.into() });
}

fn signatures(st: &AppState) -> Vec<(String, String)> {
    let mut v: Vec<_> = st.settings.lock().unwrap().signatures.iter().map(|s| (s.id.clone(), s.html.clone())).collect();
    v.sort();
    v
}

fn emails(st: &AppState) -> Vec<String> {
    st.accounts.lock().unwrap().iter().map(|a| a.email.clone()).collect()
}

#[test]
#[ignore = "richiede SAIL_TEST_IMAP"]
fn nuovo_dispositivo_ritrova_tutto() {
    let (main, second) = (user("z"), user("a"));
    let a = device();
    add(&a, &main);
    add(&a, &second);
    sign(&a, "lavoro", "<b>Anna</b>");
    {
        let mut s = a.settings.lock().unwrap();
        s.theme = "dark".into();
        s.font_size = 17;
        s.mcp_enabled = true;
        s.default_signature.insert(second.clone(), "lavoro".into());
        let db = a.db.lock().unwrap();
        db.set_sender("spam@x.it", "blocked").unwrap();
        db.set_muted(&main, "t1", true).unwrap();
        db.snooze(&main, "t2", "INBOX", 9_999_999_999).unwrap();
    }
    enable(&a, &main, None, false).unwrap();
    assert_eq!(enable(&a, &main, None, false).unwrap_err().kind, "exists");

    let b = device();
    add(&b, &main);
    assert_eq!(probe(&b, &main).unwrap().len(), 1);
    let wrong = pass();
    assert_eq!(enable(&b, &main, Some(&wrong), false).unwrap_err().kind, "passphrase");
    assert!(read_config(&b).is_none());
    assert!(enable(&b, &main, Some(&pretty(&passphrase(&a))), false).unwrap() > 0);

    assert_eq!(emails(&b), [main.clone(), second.clone()]);
    assert_eq!(b.secret(&second).unwrap().as_deref(), Some("segreta"));
    assert_eq!(b.account(&second).unwrap().color, a.account(&second).unwrap().color);
    assert_eq!(signatures(&b), signatures(&a));
    {
        let s = b.settings.lock().unwrap();
        assert_eq!((s.theme.as_str(), s.font_size, s.mcp_enabled), ("dark", 13, false));
        assert_eq!(s.default_signature[&second], "lavoro");
        let db = b.db.lock().unwrap();
        assert_eq!(db.sender_map().unwrap()["spam@x.it"], "blocked");
        assert_eq!(db.muted_set().unwrap().len(), 1);
        assert_eq!(db.snoozes().unwrap(), a.db.lock().unwrap().snoozes().unwrap());
    }
    // L'account arrivato dalla configurazione funziona davvero.
    b.with_session(&second, Slot::Sync, |s| s.noop().map_err(|e| e.to_string())).unwrap();
    // A regime nessuno scrive più e la cartella resta con un solo file, invisibile in Sail.
    for _ in 0..3 {
        assert_eq!((round(&a), round(&b)), (0, 0));
    }
    let uid = probe(&a, &main).unwrap()[0].0;
    assert_eq!((round(&a), round(&b)), (0, 0));
    let files = probe(&a, &main).unwrap();
    assert_eq!((files.len(), files[0].0), (1, uid));
    let folders = b.with_session(&main, Slot::Ui, |s| mail::list_folders(s, &main)).unwrap();
    assert!(folders.iter().all(|f| f.display != FOLDER));
    let raw = b.with_session(&main, Slot::Ui, |s| mail::fetch_raw(s, FOLDER, uid)).unwrap();
    let text = String::from_utf8_lossy(&raw);
    assert!(!text.contains("segreta") && !text.contains(&second));
}

#[test]
#[ignore = "richiede SAIL_TEST_IMAP"]
fn modifiche_nei_due_sensi() {
    let (main, second) = (user("m"), user("s"));
    let (a, b) = (device(), device());
    add(&a, &main);
    add(&a, &second);
    sign(&a, "uno", "1");
    sign(&a, "due", "2");
    enable(&a, &main, None, false).unwrap();
    add(&b, &main);
    sign(&b, "solo-b", "b");
    enable(&b, &main, Some(&passphrase(&a)), false).unwrap();
    round(&a);
    assert_eq!(signatures(&a).len(), 3);

    // Firme diverse modificate insieme: restano entrambe. Eliminazione propagata.
    sign(&a, "uno", "1a");
    sign(&b, "due", "2b");
    b.settings.lock().unwrap().signatures.retain(|s| s.id != "solo-b");
    b.db.lock().unwrap().set_sender("x@x.it", "priority").unwrap();
    round(&a);
    round(&b);
    round(&a);
    let want = vec![("due".to_string(), "2b".to_string()), ("uno".to_string(), "1a".to_string())];
    assert_eq!(signatures(&a), want);
    assert_eq!(signatures(&b), want);
    assert_eq!(a.db.lock().unwrap().sender_map().unwrap()["x@x.it"], "priority");

    // Due file scritti nello stesso momento: si uniscono e ne resta uno.
    let p = passphrase(&a);
    let mut m = load_state(&b, &p).unwrap();
    m.insert("setting/theme".into(), entry(json!("light"), now_ms()));
    let raw = message(&main, seal(&p, read_config(&b).unwrap().generation, &m).unwrap()).unwrap();
    b.with_session(&main, Slot::Ui, |s| mail::append_to_folder(s, FOLDER, &raw)).unwrap();
    sign(&a, "uno", "1c");
    round(&a);
    assert_eq!(a.settings.lock().unwrap().theme, "light");
    assert_eq!(probe(&a, &main).unwrap().len(), 1);
    round(&b);
    assert_eq!(signatures(&b)[1].1, "1c");

    // Account rimosso su un dispositivo: sparisce dall'altro. Ricollegato: ritorna.
    remove_account(&b, &second).unwrap();
    round(&b);
    round(&a);
    assert_eq!(emails(&a), [main.clone()]);
    assert_eq!(a.secret(&second).unwrap(), None);
    add(&a, &second);
    round(&a);
    round(&b);
    assert_eq!(emails(&b), [main.clone(), second.clone()]);

    // File locali persi: si riprendono, senza svuotare l'altro dispositivo.
    std::fs::write(a.dir.join("settings.json"), "{rovinato").unwrap();
    std::fs::write(a.dir.join("accounts.json"), "").unwrap();
    std::fs::remove_file(a.dir.join("cache.sqlite")).unwrap();
    let _ = std::fs::remove_file(a.dir.join("cache.sqlite-wal"));
    let again = AppState::new(a.dir.clone()).unwrap();
    add(&again, &main);
    again.store_secret(SECRET, &p).unwrap();
    round(&again);
    round(&b);
    for d in [&again, &b] {
        assert_eq!(emails(d), [main.clone(), second.clone()]);
        assert_eq!(signatures(d).len(), 2);
        assert_eq!(d.settings.lock().unwrap().theme, "light");
        assert_eq!(d.db.lock().unwrap().sender_map().unwrap()["x@x.it"], "priority");
    }

    // Casella principale rimossa: si spegne solo qui.
    remove_account(&b, &main).unwrap();
    assert!(read_config(&b).is_none() && b.secret(SECRET).unwrap().is_none());
    assert_eq!(round(&again), 0);
    assert_eq!(emails(&again).len(), 2);
}

#[test]
#[ignore = "richiede SAIL_TEST_IMAP"]
fn cambio_passphrase_cartella_persa_e_disattivazione() {
    let main = user("p");
    let (a, b) = (device(), device());
    add(&a, &main);
    enable(&a, &main, None, false).unwrap();
    let old = passphrase(&a);
    add(&b, &main);
    enable(&b, &main, Some(&old), false).unwrap();
    sign(&b, "b", "da b");
    round(&b);

    // Cambio: raccoglie anche ciò che era in arrivo; l'altro si ferma senza sovrascrivere.
    enable(&a, &main, None, true).unwrap();
    assert_ne!(passphrase(&a), old);
    assert_eq!(signatures(&a).len(), 1);
    sign(&b, "b2", "offline");
    let cfg = read_config(&b).unwrap();
    let uid = probe(&a, &main).unwrap()[0].0;
    assert_eq!(run_recorded(&b, &cfg).unwrap_err().kind, "passphrase");
    assert_eq!(probe(&a, &main).unwrap()[0].0, uid);
    assert_eq!(enable(&b, &main, Some(&old), false).unwrap_err().kind, "passphrase");
    enable(&b, &main, Some(&passphrase(&a)), false).unwrap();
    round(&a);
    assert_eq!(signatures(&a).len(), 2);

    // Cartella eliminata a mano: si ricrea.
    a.with_session(&main, Slot::Ui, |s| {
        s.examine("INBOX").map_err(|e| e.to_string())?;
        s.delete(FOLDER).map_err(|e| e.to_string())
    })
    .unwrap();
    round(&b);
    assert_eq!(probe(&a, &main).unwrap().len(), 1);
    round(&a);
    assert_eq!(signatures(&a).len(), 2);

    // Versione futura: non si tocca nulla.
    let mut future = seal(&passphrase(&a), 1, &Map::new()).unwrap();
    future[7] = b'2';
    let raw = message(&main, future).unwrap();
    a.with_session(&main, Slot::Ui, |s| mail::append_to_folder(s, FOLDER, &raw)).unwrap();
    assert_eq!(run_recorded(&a, &read_config(&a).unwrap()).unwrap_err().kind, "version");
    assert_eq!(probe(&a, &main).unwrap().len(), 2);

    disable(&a, true).unwrap();
    assert!(probe(&a, &main).unwrap().is_empty());
    assert_eq!(emails(&a), [main]);
}
