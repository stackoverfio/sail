// Interfaccia di Sail. Legge dalla cache locale tramite i comandi del core Rust
// e si aggiorna quando la sincronizzazione in background segnala novità.
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const openUrl = (url) => window.__TAURI__.opener.openUrl(url);
const dialog = window.__TAURI__.dialog;

const $ = (id) => document.getElementById(id);

const PROVIDERS = {
  gmail: { imap: "imap.gmail.com", imapPort: 993, smtp: "smtp.gmail.com", smtpPort: 465 },
  icloud: { imap: "imap.mail.me.com", imapPort: 993, smtp: "smtp.mail.me.com", smtpPort: 587 },
  fastmail: { imap: "imap.fastmail.com", imapPort: 993, smtp: "smtp.fastmail.com", smtpPort: 465 },
  yahoo: { imap: "imap.mail.yahoo.com", imapPort: 993, smtp: "smtp.mail.yahoo.com", smtpPort: 465 },
};
const DOMAIN_PROVIDER = {
  "gmail.com": "gmail", "googlemail.com": "gmail",
  "icloud.com": "icloud", "me.com": "icloud", "mac.com": "icloud",
  "fastmail.com": "fastmail", "fastmail.fm": "fastmail",
  "yahoo.com": "yahoo", "yahoo.it": "yahoo", "ymail.com": "yahoo",
};
const ACCENTS = ["#42a8f5", "#007cff", "#2563eb", "#7c3aed", "#db2777", "#dc2626", "#ea580c", "#16a34a", "#0891b2", "#475569"];

const state = {
  accounts: [],
  settings: {},
  googleBuiltin: false,
  version: "",
  folders: [],
  view: { account: null, folder: null, role: "inbox" }, // account null = unificata
  threads: [],
  selected: null, // {account, folder, thread_id}
  thread: [], // FullMessage[]
  collapsed: new Set(),
  collapsedAccounts: new Set(),
  showImages: new Set(),
  composer: null,
  syncing: false,
};

// ------------------------------------------------------------------ utilità

function toast(text, { error = false, action = null, onAction = null, ms } = {}) {
  const t = $("toast");
  $("toast-text").textContent = text;
  t.classList.toggle("err", error);
  const btn = $("toast-action");
  btn.classList.toggle("hidden", !action);
  btn.textContent = action || "";
  btn.onclick = () => {
    t.classList.add("hidden");
    onAction && onAction();
  };
  t.classList.remove("hidden");
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => t.classList.add("hidden"), ms ?? (error ? 6000 : 2500));
}

function color(seed) {
  let h = 0;
  for (const c of seed || "?") h = (h * 31 + c.charCodeAt(0)) % 360;
  return `hsl(${h} 55% 48%)`;
}
function avatar(name, email) {
  const el = document.createElement("div");
  el.className = "avatar";
  const label = (name || email || "?").trim();
  const parts = label.replace(/[^\p{L}\p{N} ]/gu, "").split(/\s+/).filter(Boolean);
  el.textContent = ((parts[0]?.[0] || "?") + (parts[1]?.[0] || "")).toUpperCase();
  el.style.background = color(email || name);
  return el;
}

function fmtDate(ts, long = false) {
  if (!ts) return "";
  const d = new Date(ts * 1000);
  const now = new Date();
  if (long) return d.toLocaleString("it-IT", { dateStyle: "full", timeStyle: "short" });
  if (d.toDateString() === now.toDateString()) return d.toLocaleTimeString("it-IT", { hour: "2-digit", minute: "2-digit" });
  const diff = (now - d) / 86400000;
  if (diff < 6) return d.toLocaleDateString("it-IT", { weekday: "short" });
  return d.toLocaleDateString("it-IT", { day: "numeric", month: "short", year: d.getFullYear() === now.getFullYear() ? undefined : "numeric" });
}
function fmtSize(n) {
  if (n < 1024) return `${n} B`;
  if (n < 1048576) return `${(n / 1024).toFixed(0)} KB`;
  return `${(n / 1048576).toFixed(1)} MB`;
}
function esc(s) {
  return String(s ?? "").replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
}
function debounce(fn, ms) {
  let t;
  return (...a) => {
    clearTimeout(t);
    t = setTimeout(() => fn(...a), ms);
  };
}
const acct = (email) => state.accounts.find((a) => a.email === email);
/** Nome dell'account nella barra laterale: il titolo scelto dall'utente, altrimenti l'indirizzo. */
const acctLabel = (email) => acct(email)?.title || email;
const acctColor = (email) => acct(email)?.color || "#888";
/** Codice colore degli account: solo nelle viste che mostrano più account. */
const colorCoded = () => S().color_coding !== false && !state.view.account && state.accounts.filter((a) => !(S().unified_hidden || []).includes(a.email)).length > 1;
/** Avatar con l'anello del colore dell'account; senza avatar resta un pallino colorato. */
function acctAvatar(name, email, account) {
  const av = avatar(name, email);
  if (!colorCoded()) return av;
  const wrap = document.createElement("div");
  wrap.className = "avatar-wrap ring";
  wrap.style.setProperty("--ring", acctColor(account));
  wrap.title = acctLabel(account) === account ? account : `${acctLabel(account)} · ${account}`;
  wrap.append(av);
  wrap.insertAdjacentHTML("beforeend", `<span class="acct-pip" style="background:${acctColor(account)}"></span>`);
  return wrap;
}
const myAddresses = () => state.accounts.map((a) => a.email.toLowerCase());
const S = () => state.settings;

// ------------------------------------------------------------------ aspetto

function applyAppearance() {
  const s = S();
  const root = document.documentElement;
  root.dataset.theme = s.theme || "system";
  root.classList.toggle("compact", s.density === "compact");
  root.classList.toggle("list-compact", s.list_view === "compact");
  root.style.setProperty("--preview-lines", String(s.preview_lines ?? 1));
  root.style.setProperty("--fs", `${s.font_size || 13}px`);
  root.style.setProperty("--accent", s.accent || "#2563eb");
  const av = s.avatars || (s.show_avatars === false ? "none" : "everywhere");
  s.avatars = av;
  s.show_avatars = av !== "none";
  document.body.classList.toggle("no-avatars", av === "none" || av === "viewer");
  document.body.classList.toggle("no-reader-avatars", av === "none" || av === "list");
}

async function saveSettings() {
  try {
    await invoke("save_settings", { settings: state.settings });
  } catch (err) {
    toast(String(err), { error: true });
  }
  applyAppearance();
}

// ------------------------------------------------------------------ setup account

function applyProvider(key) {
  const p = PROVIDERS[key];
  if (!p) return;
  $("imap_host").value = p.imap;
  $("imap_port").value = p.imapPort;
  $("smtp_host").value = p.smtp;
  $("smtp_port").value = p.smtpPort;
}
// Dove generare la password per le app, per provider.
const APP_PW_HELP = {
  gmail: ["Gmail: attiva la verifica in due passaggi, poi crea la password in", "https://myaccount.google.com/apppasswords", "Account Google → Password per le app"],
  icloud: ["iCloud: crea una password specifica per le app in", "https://account.apple.com/account/manage", "Account Apple → Accesso e sicurezza"],
  yahoo: ["Yahoo: genera la password per le app in", "https://login.yahoo.com/account/security", "Sicurezza dell'account Yahoo"],
  fastmail: ["Fastmail: crea una password per le app (accesso IMAP e SMTP) in", "https://app.fastmail.com/settings/security/apppasswords", "Impostazioni → Privacy e sicurezza"],
};
function updatePwHelp(key) {
  const h = APP_PW_HELP[key];
  const el = $("pw-help");
  if (!h) {
    el.textContent = "Usa la password per le app del tuo provider, se la prevede; altrimenti la password normale.";
    return;
  }
  el.innerHTML = `${esc(h[0])} <a href="#">${esc(h[2])}</a>.`;
  el.querySelector("a").onclick = (e) => {
    e.preventDefault();
    openUrl(h[1]);
  };
}
function autoDetect() {
  const sel = $("provider").value;
  updatePwHelp(sel === "auto" ? DOMAIN_PROVIDER[$("email").value.split("@")[1]?.toLowerCase()] : sel);
  if (sel !== "auto") return applyProvider(sel);
  const domain = $("email").value.split("@")[1]?.toLowerCase();
  if (!domain) return;
  const key = DOMAIN_PROVIDER[domain];
  if (key) applyProvider(key);
  else {
    $("imap_host").value ||= `imap.${domain}`;
    $("smtp_host").value ||= `smtp.${domain}`;
  }
}
updatePwHelp(null);
$("provider").addEventListener("change", () => {
  if ($("provider").value === "custom") $("advanced").open = true;
  autoDetect();
});
$("email").addEventListener("input", () => {
  autoDetect();
  // Il nome utente segue l'email finché non viene modificato a mano.
  if (!$("username").dataset.edited) $("username").value = $("email").value.trim();
});
$("username").addEventListener("input", () => {
  $("username").dataset.edited = $("username").value && $("username").value !== $("email").value.trim() ? "1" : "";
});

function showSetup(adding) {
  $("setup-title").textContent = adding ? "Aggiungi un account" : "Benvenuto in Sail";
  $("setup-close").classList.toggle("hidden", !adding);
  $("google-creds").classList.toggle("hidden", state.googleBuiltin);
  $("setup-form").classList.remove("hidden");
  $("setup-restore").classList.add("hidden");
  // Il client OAuth arrivato con la configurazione vale anche per i prossimi account Google.
  const g = state.accounts.find((a) => a.auth === "google" && a.oauth_client_id);
  if (g && !$("g-client-id").value) {
    $("g-client-id").value = g.oauth_client_id;
    $("g-client-secret").value = g.oauth_client_secret || "";
  }
  $("setup").classList.remove("hidden");
}
$("setup-close").onclick = () => $("setup").classList.add("hidden");

async function accountAdded(cfg) {
  const first = $("app").classList.contains("hidden");
  $("password").value = "";
  state.accounts = state.accounts.filter((a) => a.email !== cfg.email).concat(cfg);
  // Primo account su questo dispositivo: può esserci la configurazione di un altro.
  if (first && (await invoke("profile_probe", { email: cfg.email }).catch(() => false))) return showRestore(cfg.email);
  $("setup").classList.add("hidden");
  toast(`Account ${cfg.email} collegato: sincronizzazione in corso…`, { ms: 4000 });
  if ($("app").classList.contains("hidden")) startApp();
  else refreshAll();
  if (!$("settings").classList.contains("hidden")) renderSettings();
}

$("setup-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  autoDetect();
  const email = $("email").value.trim();
  const config = {
    email,
    name: $("name").value.trim(),
    username: $("username").value.trim() || email,
    imap_host: $("imap_host").value.trim(),
    imap_port: Number($("imap_port").value) || 993,
    smtp_host: $("smtp_host").value.trim(),
    smtp_port: Number($("smtp_port").value) || 465,
  };
  const btn = $("setup-btn");
  btn.disabled = true;
  btn.textContent = "Connessione in corso…";
  $("setup-error").classList.add("hidden");
  try {
    await accountAdded(await invoke("setup_account", { config, password: $("password").value }));
  } catch (err) {
    $("setup-error").textContent = String(err);
    $("setup-error").classList.remove("hidden");
    $("advanced").open = true;
  } finally {
    btn.disabled = false;
    btn.textContent = "Collega account";
  }
});

// Wizard del client Google: link alla console, file JSON scaricato o JSON incollato.
document.querySelectorAll(".g-steps a[data-url]").forEach((a) => (a.onclick = (e) => {
  e.preventDefault();
  openUrl(a.dataset.url);
}));
function fillGoogleClient(text) {
  try {
    const v = JSON.parse(text);
    const c = v.installed || v.web || v;
    if (!c.client_id) return false;
    $("g-client-id").value = c.client_id;
    $("g-client-secret").value = c.client_secret || "";
    toast("Client Google caricato");
    return true;
  } catch {
    return false;
  }
}
$("g-client-id").addEventListener("paste", (e) => {
  const text = e.clipboardData?.getData("text") || "";
  if (text.trim().startsWith("{") && fillGoogleClient(text)) e.preventDefault();
});
$("g-json").onclick = async () => {
  const path = await dialog.open({ multiple: false, directory: false, filters: [{ name: "JSON", extensions: ["json"] }] });
  if (!path) return;
  try {
    if (!fillGoogleClient(await invoke("read_text_file", { path }))) toast("Il file non contiene un client OAuth di Google", { error: true });
  } catch (e) {
    toast(String(e), { error: true });
  }
};
$("g-client-id").value = localStorage.getItem("googleClientId") || "";
$("g-client-secret").value = localStorage.getItem("googleClientSecret") || "";
$("google-btn").addEventListener("click", async () => {
  const clientId = state.googleBuiltin ? null : $("g-client-id").value.trim();
  const clientSecret = state.googleBuiltin ? null : $("g-client-secret").value.trim();
  if (!state.googleBuiltin && (!clientId || !clientSecret)) {
    $("google-creds").open = true;
    return $("g-client-id").focus();
  }
  if (!state.googleBuiltin) {
    localStorage.setItem("googleClientId", clientId);
    localStorage.setItem("googleClientSecret", clientSecret);
  }
  const btn = $("google-btn");
  const status = $("google-status");
  btn.disabled = true;
  status.className = "muted small";
  status.textContent = "Completa l'accesso nel browser che si è appena aperto…";
  try {
    const cfg = await invoke("google_sign_in", { clientId, clientSecret });
    status.classList.add("hidden");
    await accountAdded(cfg);
  } catch (err) {
    status.textContent = String(err);
    status.className = "small error";
  } finally {
    btn.disabled = false;
  }
});

// ------------------------------------------------------------------ configurazione tra dispositivi

/** Lettore di QR: c'è solo su iPhone e iPad. */
const barcode = window.__TAURI__.barcodeScanner;

/** Inquadra il QR di un altro dispositivo. Restituisce {pass, email}, o null se annullato. */
async function scanProfileQr() {
  let perm = await barcode.checkPermissions();
  if (perm !== "granted") perm = await barcode.requestPermissions();
  if (perm !== "granted") throw "Consenti a Sail l'uso della fotocamera in Impostazioni di iOS, oppure scrivi la passphrase a mano";
  const root = document.documentElement;
  root.classList.add("scanning");
  $("scanner").classList.remove("hidden");
  let cancelled = false;
  try {
    const aborted = new Promise((res) => ($("scanner-cancel").onclick = () => {
      cancelled = true;
      barcode.cancel().catch(() => {});
      res(null);
    }));
    const r = await Promise.race([barcode.scan({ windowed: true, formats: [barcode.Format.QRCode] }), aborted]);
    if (!r) return null;
    const m = /^sail-sync:1:([0-9A-Z]+):(.+)$/.exec(r.content);
    if (!m) throw "Questo QR non è di Sail";
    return { pass: m[1], email: m[2] };
  } catch (e) {
    if (cancelled) return null;
    throw e;
  } finally {
    root.classList.remove("scanning");
    $("scanner").classList.add("hidden");
  }
}

/** Campo per la passphrase, con il QR dove c'è la fotocamera. `onDone` riceve le voci aggiornate. */
function passphraseForm(email, label, onDone) {
  const f = document.createElement("form");
  f.className = "pass-form";
  f.innerHTML = `
    <input class="pass-in" placeholder="XXXX-XXXX-XXXX-XXXX-XXXX-XXXX" aria-label="Passphrase" spellcheck="false" autocomplete="off" autocapitalize="characters" autocorrect="off" />
    <p class="error small hidden"></p>
    <div class="pass-actions"><button class="primary" type="submit">${esc(label)}</button>${barcode ? `<button type="button" class="pass-scan">Inquadra il QR</button>` : ""}</div>`;
  const input = f.querySelector(".pass-in");
  const error = f.querySelector(".error");
  const btn = f.querySelector(".primary");
  const showError = (e) => {
    error.textContent = e?.message || String(e);
    error.classList.remove("hidden");
  };
  f.onsubmit = async (ev) => {
    ev.preventDefault();
    if (!input.value.trim()) return input.focus();
    error.classList.add("hidden");
    btn.disabled = true;
    btn.textContent = "Collegamento in corso…";
    try {
      const n = await invoke("profile_enable", { email, passphrase: input.value, replace: false });
      await reloadProfile();
      onDone(n);
    } catch (e) {
      showError(e);
    } finally {
      btn.disabled = false;
      btn.textContent = label;
    }
  };
  if (barcode) f.querySelector(".pass-scan").onclick = async () => {
    error.classList.add("hidden");
    try {
      const r = await scanProfileQr();
      if (!r) return;
      if (r.email.toLowerCase() !== email.toLowerCase()) return showError(`Questo QR è della casella ${r.email}, non di ${email}`);
      input.value = r.pass;
      f.requestSubmit();
    } catch (e) {
      showError(e);
    }
  };
  return f;
}

function showRestore(email) {
  $("setup-form").classList.add("hidden");
  $("setup-restore").classList.remove("hidden");
  $("setup").classList.remove("hidden");
  const enter = () => {
    $("setup").classList.add("hidden");
    startApp();
  };
  $("restore-form").replaceChildren(passphraseForm(email, "Ripristina la configurazione", () => {
    enter();
    const n = state.accounts.length;
    toast(`Configurazione ripristinata: ${n === 1 ? "1 account" : `${n} account`}. Scarico la posta…`, { ms: 5000 });
  }));
  $("restore-skip").onclick = enter;
}

/** Rilegge account e impostazioni dal core. Gli oggetti già in uso si aggiornano sul posto:
 *  un campo aperto nelle Impostazioni continua a scrivere nella voce giusta. */
async function reloadProfile() {
  const s = await invoke("get_state");
  const keep = (old, list, id) => list.map((x) => {
    const o = (old || []).find((y) => y[id] === x[id]);
    return o ? Object.assign(o, x) : x;
  });
  for (const k of ["signatures", "templates", "smart_folders"]) s.settings[k] = keep(state.settings[k], s.settings[k], "id");
  Object.assign(state.settings, s.settings);
  state.accounts = keep(state.accounts, s.accounts, "email");
  applyAppearance();
}
listen("profile-changed", async () => {
  await reloadProfile();
  if ($("app").classList.contains("hidden")) return;
  if (!state.accounts.length) return location.reload();
  if (state.view.account && !state.accounts.some((a) => a.email === state.view.account)) state.view = { account: null, folder: null, role: "inbox" };
  refreshAll();
  // Non si ridisegna sotto le dita di chi sta scrivendo.
  const typing = $("settings-pane").contains(document.activeElement) && document.activeElement.matches("input, textarea, [contenteditable]");
  if (!$("settings").classList.contains("hidden") && !typing) renderSettings();
});

async function renderDevices(pane, add) {
  const st = await invoke("profile_status");
  const btn = (text, onclick, cls = "") => {
    const b = Object.assign(document.createElement("button"), { textContent: text, className: cls });
    b.onclick = async () => {
      b.disabled = true;
      try {
        await onclick(b);
      } catch (e) {
        toast(e?.message || String(e), { error: true });
      } finally {
        b.disabled = false;
      }
    };
    return b;
  };
  const note = (html) => pane.insertAdjacentHTML("beforeend", `<p class="muted small">${html}</p>`);
  note("Tieni uguali account, password, firme, modelli e preferenze su tutti i tuoi dispositivi. Sail salva la configurazione cifrata in una cartella della tua casella principale: nessun altro server, e senza la passphrase nessuno può leggerla.");

  if (!st.primary) {
    if (!state.accounts.length) return;
    const pick = document.createElement("select");
    pick.innerHTML = state.accounts.map((a) => `<option>${esc(a.email)}</option>`).join("");
    const joinBox = document.createElement("div");
    pick.onchange = () => joinBox.replaceChildren();
    const start = async (replace) => {
      try {
        await invoke("profile_enable", { email: pick.value, passphrase: null, replace });
      } catch (e) {
        if (e?.kind !== "exists") throw e;
        joinBox.replaceChildren(
          h4("Configurazione già presente"),
          Object.assign(document.createElement("p"), { className: "muted small", textContent: "Un altro dispositivo usa già questa casella. Inserisci la sua passphrase: gli account e le firme si uniscono, per le preferenze valgono quelle già salvate." }),
          passphraseForm(pick.value, "Collega questo dispositivo", () => {
            toast("Dispositivo collegato");
            refreshAll();
            renderSettings();
          }),
          btn("Ho perso la passphrase: ricomincia da questo dispositivo", async () => {
            if (!confirm("Sostituire la configurazione salvata con quella di questo dispositivo? Gli altri dispositivi chiederanno la nuova passphrase.")) return;
            await start(true);
          }, "link")
        );
        return;
      }
      await renderSettings();
      document.querySelector("#settings-pane .pass-show")?.click();
    };
    add(
      row("Casella principale", "È l'indirizzo che inserirai per primo sugli altri dispositivi.", pick),
      btn("Attiva", (b) => {
        b.textContent = "Attivazione…";
        return start(false).finally(() => (b.textContent = "Attiva"));
      }, "primary pass-start"),
      joinBox
    );
    return;
  }

  const badge = Object.assign(document.createElement("span"), { className: st.error ? "error small" : "muted small" });
  badge.textContent = st.error ? "Da controllare" : st.last_ok ? `Aggiornata ${fmtDate(st.last_ok, true)}` : "In attesa della prima sincronizzazione";
  add(row(esc(st.primary), st.error ? `<span class="error">${esc(st.error.message)}</span>` : "Casella principale", badge));
  if (st.error?.kind === "passphrase") {
    add(passphraseForm(st.primary, "Ricollega", () => {
      toast("Dispositivo ricollegato");
      refreshAll();
      renderSettings();
    }));
  }

  // Con la passphrase superata non c'è nulla di valido da mostrare.
  if (st.error?.kind !== "passphrase") {
    add(h4("Aggiungi un dispositivo"));
    note(`Installa Sail sull'altro dispositivo e collega <b>${esc(st.primary)}</b> con la sua password: Sail chiederà questa passphrase e recupererà il resto. Su iPhone puoi inquadrare il QR.`);
    const box = document.createElement("div");
    box.className = "pass-box hidden";
    const show = btn("Mostra passphrase e QR", async () => {
      if (!box.classList.contains("hidden")) {
        box.classList.add("hidden");
        box.replaceChildren();
        show.textContent = "Mostra passphrase e QR";
        return;
      }
      const p = await invoke("profile_passphrase");
      box.innerHTML = `<div class="pass-qr">${p.qr}</div><div><code class="pass-text">${esc(p.text)}</code><p class="muted small">Conservala nel tuo gestore di password. Puoi rivederla da qualsiasi dispositivo attivo; se li perdi tutti non si può recuperare, ma basta riconfigurare gli account a mano e nessuna email va persa.</p></div>`;
      box.lastElementChild.appendChild(btn("Copia", () => navigator.clipboard.writeText(p.text).then(() => toast("Passphrase copiata"))));
      box.classList.remove("hidden");
      show.textContent = "Nascondi";
    }, "pass-show");
    add(show, box);
  }

  add(h4("Cosa si sincronizza"));
  note("Account con server, password e accessi Google; firme, modelli e nomi mittente; cartelle smart e barra laterale; mittenti bloccati e prioritari; conversazioni silenziate e posticipate; preferenze.");
  note("Restano su ogni dispositivo: invii programmati e promemoria, server MCP, spaziatura e dimensione del testo.");

  add(h4("Gestione"));
  add(
    row("Cambia passphrase", "Se hai perso un dispositivo o qualcuno l'ha vista. Gli altri dispositivi chiederanno quella nuova. Chi aveva quella vecchia può però aver già letto le password: cambia anche quelle.", btn("Cambia…", async () => {
      if (!confirm("Generare una nuova passphrase? Andrà inserita su tutti gli altri dispositivi.")) return;
      await invoke("profile_enable", { email: st.primary, passphrase: null, replace: true });
      await renderSettings();
      document.querySelector("#settings-pane .pass-show")?.click();
    })),
    row("Disattiva qui", "Account e impostazioni restano su questo dispositivo, che smette di aggiornarsi con gli altri.", btn("Disattiva", async () => {
      await invoke("profile_disable", { erase: false });
      renderSettings();
    })),
    row("Disattiva ed elimina dalla casella", "Cancella la configurazione cifrata. Per spegnere del tutto, disattiva prima gli altri dispositivi: uno ancora attivo la ricrea.", btn("Elimina…", async () => {
      if (!confirm("Eliminare la configurazione cifrata dalla casella?")) return;
      await invoke("profile_disable", { erase: true });
      renderSettings();
    }, "danger"))
  );
}

// ------------------------------------------------------------------ avvio

async function boot() {
  const s = await invoke("get_state");
  state.accounts = s.accounts;
  state.settings = s.settings;
  state.googleBuiltin = s.google_configured;
  state.version = s.version;
  applyAppearance();
  if (!state.accounts.length) return showSetup(false);
  startApp();
}

// ------------------------------------------------------------------ aggiornamenti

/** Cerca una nuova versione nelle Release di GitHub; `manual` mostra anche l'esito negativo. */
async function checkForUpdate(manual) {
  const status = $("update-status");
  if (status) status.textContent = "Controllo in corso…";
  try {
    const u = await invoke("check_update");
    if (!u) {
      if (status) status.textContent = `Sail è aggiornato (${state.version}).`;
      return;
    }
    if (status) status.textContent = `Disponibile la versione ${u.version}.`;
    toast(`È disponibile Sail ${u.version}`, { action: "Installa e riavvia", onAction: installUpdate, ms: manual ? 15000 : 60000 });
  } catch (e) {
    if (status) status.textContent = "Controllo non riuscito: " + e;
  }
}
async function installUpdate() {
  toast("Download dell'aggiornamento in corso…", { ms: 120000 });
  try {
    await invoke("install_update");
  } catch (e) {
    toast("Aggiornamento non riuscito: " + e, { error: true });
  }
}
let updateTimer = null;

function startApp() {
  if (!updateTimer) {
    setTimeout(() => checkForUpdate(false), 15000);
    updateTimer = setInterval(() => checkForUpdate(false), 6 * 3600 * 1000);
  }
  $("setup").classList.add("hidden");
  $("app").classList.remove("hidden");
  if (!S().unified_inbox && state.view.account === null && state.accounts[0]) {
    state.view = { account: state.accounts[0].email, folder: null, role: "inbox" };
  }
  refreshAll();
  pollStatus();
}

const refreshAll = debounce(async () => {
  await loadFolders();
  await loadThreads();
}, 150);

listen("mail-updated", () => refreshAll());
listen("sync-state", (e) => {
  state.syncing = e.payload;
  pollStatus();
});
window.addEventListener("focus", () => invoke("sync_now"));

/** Etichette brevi dei tipi di errore, per la barra laterale. */
const SYNC_KIND = {
  google: "accesso Google",
  auth: "accesso rifiutato",
  credentials: "password mancante",
  dns: "server non raggiungibile",
  network: "connessione",
  timeout: "timeout",
  certificate: "certificato",
  quota: "casella piena",
  limit: "limite del server",
  folder: "cartella",
  server: "errore del server",
  local: "cache locale",
  unknown: "errore",
};
/** Ancora più brevi, per lo spazio accanto a Impostazioni. */
const SYNC_KIND_SHORT = { google: "Google", auth: "Accesso", credentials: "Password", dns: "Offline", network: "Rete", timeout: "Timeout", certificate: "Certificato", quota: "Piena", limit: "Limite", folder: "Cartella", server: "Server", local: "Cache", unknown: "Errore" };
let lastStatus = null;

async function pollStatus() {
  const st = await invoke("sync_status");
  lastStatus = st;
  const dot = $("sync-indicator");
  const errors = Object.values(st.errors);
  dot.className = "sync-dot" + (st.syncing ? " busy" : errors.length ? " err" : "");
  const box = $("sync-status");
  box.classList.toggle("has-err", !!errors.length && !st.syncing);
  box.title = errors.length ? errors.map((e) => `${acctLabel(e.account)}: ${e.title}`).join("\n") + "\nClicca per i dettagli" : st.last_sync ? "Ultimo aggiornamento " + fmtDate(st.last_sync, true) : "Stato sincronizzazione";
  $("sync-text").textContent = st.syncing
    ? "Sincronizzazione…"
    : errors.length === 1
      ? SYNC_KIND_SHORT[errors[0].kind] || "Errore"
      : errors.length
        ? `${errors.length} errori`
        : st.last_sync
          ? fmtDate(st.last_sync)
          : "";
  if (!$("sync-panel").classList.contains("hidden")) renderSyncPanel();
}

/** "18:53" oggi, altrimenti giorno e ora. */
const fmtTime = (ts) => {
  const d = new Date(ts * 1000);
  return d.toDateString() === new Date().toDateString()
    ? d.toLocaleTimeString("it-IT", { hour: "2-digit", minute: "2-digit" })
    : d.toLocaleString("it-IT", { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
};
const fmtMs = (ms) => (ms < 1000 ? `${ms} ms` : `${(ms / 1000).toFixed(1).replace(".", ",")} s`);

/** Pannello che si apre cliccando lo stato: per ogni account cosa è successo e cosa fare. */
function renderSyncPanel() {
  const st = lastStatus;
  const p = $("sync-panel");
  if (!st) return;
  const openDetails = new Set([...p.querySelectorAll(".sp-detail[open]")].map((d) => d.dataset.acct));
  p.innerHTML = "";
  const head = document.createElement("div");
  head.className = "sp-head";
  head.innerHTML = `<b>Sincronizzazione</b><span class="muted small">${st.syncing ? "in corso…" : st.last_sync ? "ultimo giro " + fmtTime(st.last_sync) : ""}</span>`;
  const now = document.createElement("button");
  now.className = "link small";
  now.textContent = "Sincronizza ora";
  now.disabled = st.syncing;
  now.onclick = (ev) => {
    ev.stopPropagation();
    invoke("sync_now");
    toast("Sincronizzazione avviata");
  };
  head.appendChild(now);
  p.appendChild(head);
  for (const a of state.accounts) {
    const e = st.errors[a.email];
    const ok = st.accounts?.[a.email];
    const card = document.createElement("div");
    card.className = "sp-acct" + (e ? " err" : "");
    const name = `<span class="sp-dot" style="background:${esc(acctColor(a.email))}"></span><span class="sp-name">${esc(acctLabel(a.email))}</span>`;
    if (!e) {
      card.innerHTML = `<div class="sp-row">${name}<span class="muted small">${ok ? `aggiornato alle ${fmtTime(ok[0])} · ${fmtMs(ok[1])}` : st.syncing ? "in corso…" : "in attesa"}</span></div>`;
      p.appendChild(card);
      continue;
    }
    const where = [e.stage === "cartella" ? null : e.stage, e.folder ? `cartella «${e.folder}»` : null].filter(Boolean).join(" · ");
    const series = e.count > 1 ? `da ${e.count} tentativi, dalle ${fmtTime(e.since)}` : `alle ${fmtTime(e.at)}`;
    card.innerHTML = `
      <div class="sp-row">${name}<span class="sp-kind">${esc(SYNC_KIND[e.kind] || "errore")}</span></div>
      <div class="sp-title">${esc(e.title)}</div>
      <div class="muted small">${esc(where ? where + " · " : "")}${esc(series)} · tentativo durato ${fmtMs(e.took_ms)}</div>
      <p class="sp-hint">${esc(e.hint)}</p>
      <details class="sp-detail" data-acct="${esc(a.email)}"${openDetails.has(a.email) ? " open" : ""}><summary>Messaggio tecnico</summary><code>${esc(e.detail)}</code></details>
      <div class="sp-actions"></div>`;
    const acts = card.querySelector(".sp-actions");
    const btn = (label, fn, cls = "") => {
      const b = document.createElement("button");
      b.textContent = label;
      if (cls) b.className = cls;
      b.onclick = (ev) => {
        ev.stopPropagation();
        fn(b);
      };
      acts.appendChild(b);
      return b;
    };
    if (e.action === "google") {
      btn("Ricollega Google", async (b) => {
        b.disabled = true;
        b.textContent = "Completa l'accesso nel browser…";
        try {
          await invoke("google_sign_in", { clientId: null, clientSecret: null, reconnect: a.email });
          toast("Account ricollegato: sincronizzazione in corso");
          pollStatus();
        } catch (err) {
          toast(String(err), { error: true });
          b.disabled = false;
          b.textContent = "Ricollega Google";
        }
      }, "primary");
    } else if (e.action === "password") {
      btn("Aggiorna password", () => {
        hideSyncPanel();
        openSettings("accounts");
      }, "primary");
    }
    btn("Riprova ora", () => {
      invoke("sync_now");
      toast("Sincronizzazione avviata");
    });
    btn("Copia dettagli", () => {
      const text = `Sail ${state.version}\nAccount: ${a.email} (${a.auth === "google" ? "Google" : a.imap_host})\nTipo: ${e.kind} · ${e.title}\nFase: ${e.stage}${e.folder ? " · cartella " + e.folder : ""}\nDalle ${new Date(e.since * 1000).toISOString()}, ${e.count} tentativi, ultimo ${e.took_ms} ms\n${e.detail}`;
      navigator.clipboard.writeText(text).then(
        () => toast("Dettagli copiati"),
        (err) => toast("Copia non riuscita: " + err, { error: true })
      );
    });
    p.appendChild(card);
  }
  const foot = document.createElement("div");
  foot.className = "sp-foot";
  const log = document.createElement("button");
  log.className = "link small";
  log.textContent = "Mostra il log";
  log.onclick = () => invoke("log_path").then((path) => path && window.__TAURI__.opener.revealItemInDir(path)).catch((err) => toast(String(err), { error: true }));
  const set = document.createElement("button");
  set.className = "link small";
  set.textContent = "Impostazioni di sincronizzazione";
  set.onclick = () => {
    hideSyncPanel();
    openSettings("sync");
  };
  foot.append(log, set);
  p.appendChild(foot);
}
const hideSyncPanel = () => $("sync-panel").classList.add("hidden");
$("sync-status").onclick = (ev) => {
  ev.stopPropagation();
  const p = $("sync-panel");
  if (!p.classList.contains("hidden")) return hideSyncPanel();
  const r = $("sync-status").getBoundingClientRect();
  p.style.left = `${Math.max(8, Math.min(r.right - 360, innerWidth - 368))}px`;
  p.style.bottom = `${innerHeight - r.top + 6}px`;
  p.classList.remove("hidden");
  renderSyncPanel();
  pollStatus();
};
document.addEventListener("click", (e) => {
  if (!e.target.closest("#sync-panel")) hideSyncPanel();
});
setInterval(pollStatus, 30000);

// ------------------------------------------------------------------ barra laterale
//
// Organizzazione della barra laterale:
//   Posta in arrivo unificata (si espande per account)
//   voci fissate (default: Contrassegnate, Inviate, Bozze), ognuna unificata ed espandibile
//   sezione "Cartelle": Archivio, Spam, Cestino unificati + cartelle di ogni account
//   "Altro…" per fissare altre cartelle, sezione "Recenti" con le ultime aperte.
// Icone e stile sono di Sail.

const SYSTEM_ROLES = ["inbox", "flagged", "sent", "drafts", "archive", "junk", "trash"];
const ui = JSON.parse(localStorage.getItem("sail.sidebar") || "{}");
ui.expanded ||= {}; // chiave voce -> true/false
ui.sections ||= {}; // "folders" | "recents" | "acct:<email>" -> chiusa
ui.recents ||= [];
const saveUi = () => localStorage.setItem("sail.sidebar", JSON.stringify(ui));

const SVG = (d) => `<svg viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">${d}</svg>`;
const ICON = {
  inbox: SVG('<path d="M3 11.5 5 4.5h10l2 7"/><path d="M3 11.5V16h14v-4.5h-4.2a2.8 2.8 0 0 1-5.6 0z"/>'),
  flagged: SVG('<path d="M5 17V3.5"/><path d="M5 4h9.5l-2 3.5 2 3.5H5"/>'),
  sent: SVG('<path d="M17 3 8.5 11.5"/><path d="M17 3 11.5 17l-3-5.5L3 8.5z"/>'),
  drafts: SVG('<path d="M12.5 3.5 16.5 7.5 8 16H4v-4z"/><path d="M10.5 5.5l4 4"/>'),
  archive: SVG('<rect x="3" y="4" width="14" height="4" rx="1"/><path d="M4.5 8v7.5h11V8"/><path d="M8 11h4"/>'),
  all: SVG('<rect x="3" y="4" width="14" height="4" rx="1"/><path d="M4.5 8v7.5h11V8"/><path d="M8 11h4"/>'),
  junk: SVG('<path d="M10 3 17 16H3z"/><path d="M10 8v3.5"/><path d="M10 14h.01"/>'),
  trash: SVG('<path d="M4 6h12"/><path d="M8 6V4h4v2"/><path d="M5.5 6l.8 10h7.4l.8-10"/>'),
  folder: SVG('<path d="M3 6.5V15.5h14V7.5H9.5L8 5.5H3z"/>'),
  more: SVG('<circle cx="5" cy="10" r=".6"/><circle cx="10" cy="10" r=".6"/><circle cx="15" cy="10" r=".6"/>'),
  pin: SVG('<path d="M12.5 3 17 7.5l-2.5 1-3 3 .5 3.5-1.5 1.5-3-3L4 17l-.5-.5 3.5-3.5-3-3L5.5 8.5 9 9l3-3z"/>'),
  snooze: SVG('<circle cx="10" cy="11" r="6"/><path d="M10 8v3l2 1.5"/><path d="M4 4.5 6 3M16 4.5 14 3"/>'),
  snoozed: SVG('<circle cx="10" cy="11" r="6"/><path d="M10 8v3l2 1.5"/><path d="M4 4.5 6 3M16 4.5 14 3"/>'),
  mute: SVG('<path d="M5 8h2.5L11 5v10l-3.5-3H5z"/><path d="M14 8l4 4M18 8l-4 4"/>'),
  done: SVG('<path d="M4 10.5 8 14.5 16 5.5"/>'),
  gate: SVG('<path d="M10 2.5 16 5v4.5c0 4-2.6 6.6-6 8-3.4-1.4-6-4-6-8V5z"/><path d="M7.5 10l2 2 3.5-3.5"/>'),
  smart: SVG('<circle cx="9" cy="9" r="5"/><path d="M13 13l4 4"/><path d="M9 6.5l.8 1.7 1.7.8-1.7.8L9 11.5l-.8-1.7-1.7-.8 1.7-.8z"/>'),
  scheduled: SVG('<path d="M17 3 8.5 11.5"/><path d="M17 3 11.5 17l-3-5.5L3 8.5z"/><circle cx="15" cy="15" r="3.2" fill="var(--side-bg)"/><path d="M15 13.5V15l1 .7"/>'),
  reply: SVG('<path d="M8 5 3.5 9.5 8 14"/><path d="M3.5 9.5H11a5.5 5.5 0 0 1 5.5 5.5v1"/>'),
  replyall: SVG('<path d="M9 5 4.5 9.5 9 14"/><path d="M5.5 5 1 9.5 5.5 14"/><path d="M4.5 9.5H12a5 5 0 0 1 5 5v1"/>'),
  forward: SVG('<path d="M12 5l4.5 4.5L12 14"/><path d="M16.5 9.5H9A5.5 5.5 0 0 0 3.5 15v1"/>'),
  unread: SVG('<circle cx="10" cy="10" r="4.5"/>'),
  chevron: `<svg viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M7.5 5l5 5-5 5"/></svg>`,
};
/** Icone dei pulsanti con data-icon (toolbar di lettura, risposte). */
function paintIcons(root = document) {
  root.querySelectorAll("[data-icon]").forEach((b) => {
    if (b.querySelector(":scope > svg")) return;
    b.insertAdjacentHTML("afterbegin", ICON[b.dataset.icon] || "");
  });
}
const ROLE_LABEL = { inbox: "Posta in arrivo", flagged: "Contrassegnate", drafts: "Bozze", sent: "Inviate", archive: "Archivio", all: "Tutti i messaggi", junk: "Spam", trash: "Cestino" };

let unread = new Map(); // "account|cartella" -> n

async function loadFolders() {
  const [folders, counts, scheduled] = await Promise.all([invoke("list_folders"), invoke("unread_counts").catch(() => []), invoke("list_scheduled").catch(() => [])]);
  state.scheduledCount = scheduled.length;
  state.folders = folders;
  unread = new Map(counts.map(([a, f, n]) => [`${a}|${f}`, n]));
  renderFolders();
}

const multi = () => state.accounts.length > 1;
/** iPhone e finestre strette: una colonna alla volta, con il menu a scorrimento. */
const narrow = matchMedia("(max-width: 760px)");
narrow.addEventListener("change", () => renderFolders());
const fmtCount = (n) => (narrow.matches && n > 999 ? "999+" : n);
const unifiedOn = () => S().unified_inbox !== false || !multi();
/** Cartella di sistema di un account (l'archivio di Gmail è "Tutti i messaggi"). */
function roleFolder(email, role) {
  const fs = state.folders.filter((f) => f.account === email);
  return fs.find((f) => f.role === role) || (role === "archive" ? fs.find((f) => f.role === "all") : null);
}

/** Da una chiave della barra laterale alla vista della lista. */
function keyView(key) {
  if (key === "view:snoozed") return { account: null, folder: null, role: null, view: "snoozed" };
  if (key === "view:scheduled") return { account: null, folder: null, role: null, view: "scheduled" };
  if (key.startsWith("smart:")) return { account: null, folder: null, role: null, view: "all", smart: key.slice(6) };
  if (key.startsWith("role:")) {
    const [role, email] = key.slice(5).split("@@");
    return email ? { account: email, folder: roleFolder(email, role)?.name ?? null, role } : { account: null, folder: null, role };
  }
  const [email, name] = key.slice(2).split("|");
  return { account: email, folder: name, role: null };
}
function viewKey(v) {
  if (v.smart) return `smart:${v.smart}`;
  if (v.view) return `view:${v.view}`;
  if (!v.account) return `role:${v.role}`;
  const f = state.folders.find((x) => x.account === v.account && x.name === v.folder);
  let role = v.folder ? f?.role || "" : v.role;
  // Su Gmail "Tutti i messaggi" fa da Archivio.
  if (role === "all" && roleFolder(v.account, "archive")?.role === "all") role = "archive";
  return role && SYSTEM_ROLES.includes(role) ? `role:${role}@@${v.account}` : `f:${v.account}|${v.folder}`;
}
function keyLabel(key, withAccount = false) {
  if (key === "view:snoozed") return "Posticipati";
  if (key === "view:scheduled") return "Programmati";
  if (key.startsWith("smart:")) return (S().smart_folders || []).find((f) => f.id === key.slice(6))?.name || "Cartella smart";
  if (key.startsWith("role:")) {
    const [role, email] = key.slice(5).split("@@");
    return email && withAccount ? `${ROLE_LABEL[role]} · ${acctLabel(email)}` : email && !withAccount ? acctLabel(email) : ROLE_LABEL[role];
  }
  const [email, name] = key.slice(2).split("|");
  const f = state.folders.find((x) => x.account === email && x.name === name);
  const label = f ? ROLE_LABEL[f.role] || f.display : name;
  return withAccount && multi() ? `${label} · ${acctLabel(email)}` : label;
}
function keyIcon(key) {
  if (key === "view:snoozed") return ICON.snooze;
  if (key === "view:scheduled") return ICON.scheduled;
  if (key.startsWith("smart:")) return ICON.smart;
  if (key.startsWith("role:")) return ICON[key.slice(5).split("@@")[0]] || ICON.folder;
  const [email, name] = key.slice(2).split("|");
  const f = state.folders.find((x) => x.account === email && x.name === name);
  return ICON[f?.role] || ICON.folder;
}
function keyCount(key) {
  if (key === "view:scheduled") return state.scheduledCount || 0;
  if (key.startsWith("view:") || key.startsWith("smart:")) return 0;
  const mode = S().sidebar_badges || "inbox";
  if (mode === "none") return 0;
  const v = keyView(key);
  const role = key.startsWith("role:") ? key.slice(5).split("@@")[0] : state.folders.find((x) => x.account === v.account && x.name === v.folder)?.role;
  if (mode === "inbox" && role !== "inbox") return 0;
  if (["sent", "drafts", "trash", "junk", "archive", "all"].includes(role)) return 0;
  if (!v.account) return state.accounts.filter((a) => !(S().unified_hidden || []).includes(a.email)).reduce((n, a) => n + (unread.get(`${a.email}|${roleFolder(a.email, role)?.name}`) || 0), 0);
  return v.folder ? unread.get(`${v.account}|${v.folder}`) || 0 : 0;
}

function folderEl({ icon, label, active, onClick, count, dot }) {
  const el = document.createElement("div");
  el.className = "folder" + (active ? " active" : "");
  el.innerHTML = `${dot ? `<span class="acct-dot" style="background:${dot}"></span>` : `<span class="ico">${icon}</span>`}<span class="label">${esc(label)}</span>${count ? `<span class="count">${count}</span>` : ""}`;
  el.onclick = onClick;
  return el;
}

function isActive(v) {
  return viewKey(state.view) === viewKey(v);
}

/** Una riga della barra laterale. */
function sideItem(key, { label, icon, level = 0, expandable = false, dot = null, fav = false, title = null } = {}) {
  const v = keyView(key);
  const el = document.createElement("div");
  el.className = "folder" + (isActive(v) ? " active" : "");
  el.dataset.key = key;
  el.style.paddingLeft = `${6 + level * 14}px`;
  const open = expandable && ui.expanded[key];
  const count = keyCount(key);
  el.innerHTML =
    `<span class="chev ${expandable ? "" : "none"} ${open ? "open" : ""}">${expandable ? ICON.chevron : ""}</span>` +
    (dot ? `<span class="acct-dot" style="background:${dot}"></span>` : `<span class="ico">${icon ?? keyIcon(key)}</span>`) +
    `<span class="label"${title ? ` title="${esc(title)}"` : ""}>${esc(label ?? keyLabel(key))}</span>` +
    (count ? `<span class="count">${fmtCount(count)}</span>` : "");
  el.onclick = (e) => {
    if (e.target.closest(".chev") && expandable) {
      ui.expanded[key] = !open;
      saveUi();
      return renderFolders();
    }
    if (key === "view:scheduled") return openScheduled();
    if (v.account && !v.folder) return; // l'account non ha questa cartella
    openView(v);
  };
  el.oncontextmenu = (e) => {
    e.preventDefault();
    sidebarMenu(e.clientX, e.clientY, key, fav);
  };
  // Conversazioni trascinate qui: spostate in questa cartella.
  // Voci fissate trascinate tra loro: riordinate.
  el.addEventListener("dragover", (e) => {
    const types = e.dataTransfer.types;
    if ((types.includes("sail/threads") && dropAction(key)) || (types.includes("sail/fav") && fav)) {
      e.preventDefault();
      el.classList.add("drop");
    }
  });
  el.addEventListener("dragleave", () => el.classList.remove("drop"));
  el.addEventListener("drop", async (e) => {
    el.classList.remove("drop");
    const favKey = e.dataTransfer.getData("sail/fav");
    if (favKey && fav) {
      e.preventDefault();
      const favs = (S().sidebar_favorites || []).filter((k) => k !== favKey);
      favs.splice(favs.indexOf(key), 0, favKey);
      S().sidebar_favorites = favs;
      await saveSettings();
      return renderFolders();
    }
    const raw = e.dataTransfer.getData("sail/threads");
    if (!raw) return;
    e.preventDefault();
    const keys = JSON.parse(raw);
    const list = state.threads.filter((t) => keys.includes(tkey(t)));
    let moved = 0;
    for (const t of list) {
      const action = dropAction(key, t.account);
      if (!action) continue;
      try {
        await runAction({ account: t.account, folder: t.folder, thread_id: t.thread_id }, action);
        moved++;
      } catch (err) {
        toast(String(err), { error: true });
      }
    }
    state.multi.clear();
    renderBulk();
    if (moved) loadThreads();
  });
  if (fav) {
    el.draggable = true;
    el.addEventListener("dragstart", (e) => e.dataTransfer.setData("sail/fav", key));
  }
  return el;
}

/** Azione per una conversazione trascinata su una voce della barra laterale. */
function dropAction(key, account) {
  if (key.startsWith("view:") || key.startsWith("smart:") || key === "more") return null;
  if (key.startsWith("role:")) {
    const [role, email] = key.slice(5).split("@@");
    if (email && account && email !== account) return null;
    if (["archive", "trash", "junk", "inbox"].includes(role)) return role;
    if (role === "flagged") return "pin";
    if (!account) return "move";
    const f = roleFolder(account, role);
    return f ? "move:" + f.name : null;
  }
  const [email, name] = key.slice(2).split("|");
  if (account && email !== account) return null;
  return "move:" + name;
}

/** Cartella di sistema unificata, con le cartelle dei singoli account sotto. */
function roleGroup(nav, role, level = 0, fav = false) {
  const accounts = state.accounts.filter((a) => roleFolder(a.email, role));
  if (!accounts.length) return;
  const key = `role:${role}`;
  if (!unifiedOn()) {
    for (const a of accounts) nav.appendChild(sideItem(`role:${role}@@${a.email}`, { label: `${ROLE_LABEL[role]} · ${acctLabel(a.email)}`, level, fav }));
    return;
  }
  nav.appendChild(sideItem(key, { level, expandable: multi(), fav }));
  if (multi() && ui.expanded[key]) {
    for (const a of accounts) nav.appendChild(sideItem(`role:${role}@@${a.email}`, { label: acctLabel(a.email), dot: a.color, level: level + 1, title: a.email }));
  }
}

/** Menu su iPhone: la Posta in arrivo in testa, con sotto gli account (colore, titolo, non lette). */
function inboxHead(nav) {
  const key = "role:inbox";
  const accounts = state.accounts.filter((a) => roleFolder(a.email, "inbox"));
  if (!accounts.length) return;
  const open = multi() && (ui.expanded[key] ?? true);
  const unified = unifiedOn();
  const toggle = () => {
    ui.expanded[key] = !open;
    saveUi();
    renderFolders();
  };
  const el = document.createElement("div");
  el.className = "inbox-head" + (unified && isActive(keyView(key)) ? " active" : "");
  el.innerHTML =
    `<button class="ih-main"><span class="ico">${ICON.inbox}</span><span class="ih-text"><b>${ROLE_LABEL.inbox}</b><span>${esc(multi() ? "Tutti gli account" : acctLabel(accounts[0].email))}</span></span></button>` +
    (multi() ? `<button class="ih-toggle" aria-expanded="${open}" aria-label="${open ? "Nascondi" : "Mostra"} gli account"><span class="chev ${open ? "open" : ""}">${ICON.chevron}</span></button>` : "");
  el.querySelector(".ih-main").onclick = () => (unified ? openView(keyView(key)) : toggle());
  if (multi()) el.querySelector(".ih-toggle").onclick = toggle;
  nav.appendChild(el);
  if (!open) return;
  for (const a of accounts) {
    const row = sideItem(`role:inbox@@${a.email}`, { label: acctLabel(a.email), dot: a.color || "#888", title: a.email });
    row.classList.add("inbox-acct");
    nav.appendChild(row);
  }
}

function sectionHead(nav, id, title, extra = "") {
  const closed = !!ui.sections[id];
  const h = document.createElement("div");
  h.className = "folder-section";
  h.innerHTML = `<span class="label">${esc(title)}</span>${extra}<span class="chev ${closed ? "" : "open"}">${ICON.chevron}</span>`;
  h.onclick = () => {
    ui.sections[id] = !closed;
    saveUi();
    renderFolders();
  };
  nav.appendChild(h);
  return !closed;
}

/** Albero delle cartelle personali di un account, con sottocartelle comprimibili. */
function folderTree(nav, email, level) {
  const list = state.folders.filter((f) => f.account === email && !f.role);
  for (let i = 0; i < list.length; i++) {
    const f = list[i];
    const hasKids = list[i + 1] && list[i + 1].depth > f.depth;
    const key = `f:${email}|${f.name}`;
    if (hasKids && ui.expanded[key] === undefined) ui.expanded[key] = true;
    nav.appendChild(sideItem(key, { label: f.display, level: level + f.depth, expandable: hasKids }));
    if (hasKids && !ui.expanded[key]) while (list[i + 1] && list[i + 1].depth > f.depth) i++;
  }
}

function renderFolders() {
  const nav = $("folders");
  nav.innerHTML = "";
  if (!state.folders.length) {
    nav.insertAdjacentHTML("beforeend", `<div class="folder muted small">Sincronizzazione…</div>`);
    return;
  }
  const favs = (S().sidebar_favorites || []).filter((k) => k !== "role:inbox");

  // Posta in arrivo + voci fissate
  if (narrow.matches) inboxHead(nav);
  else roleGroup(nav, "inbox");
  for (const k of favs) {
    if (k.startsWith("role:") && !k.includes("@@")) roleGroup(nav, k.slice(5), 0, true);
    else if (state.folders.some((f) => k === viewKey({ account: f.account, folder: f.name }))) nav.appendChild(sideItem(k, { label: keyLabel(k, true), fav: true }));
  }

  // Posticipati e Programmati
  nav.appendChild(sideItem("view:snoozed"));
  if (state.scheduledCount) nav.appendChild(sideItem("view:scheduled"));

  // Cartelle smart (ricerche salvate)
  const smart = S().smart_folders || [];
  if (smart.length && sectionHead(nav, "smart", "Cartelle smart")) {
    for (const f of smart) nav.appendChild(sideItem(`smart:${f.id}`));
  }

  // Cartelle: ogni indirizzo email con le sue cartelle come sottocartelle
  if (sectionHead(nav, "folders", "Cartelle")) {
    for (const a of state.accounts) {
      const key = `acct:${a.email}`;
      // Sul telefono gli account partono chiusi: con molti indirizzi il menu sarebbe infinito.
      const open = ui.expanded[key] ?? !narrow.matches;
      const el = document.createElement("div");
      el.className = "folder acct-row";
      el.innerHTML = `<span class="chev ${open ? "open" : ""}">${ICON.chevron}</span><span class="acct-dot" style="background:${a.color || "#888"}"></span><span class="label" title="${esc(a.email)}">${esc(acctLabel(a.email))}</span>`;
      el.onclick = () => {
        ui.expanded[key] = !open;
        saveUi();
        renderFolders();
      };
      nav.appendChild(el);
      if (!open) continue;
      for (const role of SYSTEM_ROLES) {
        const f = roleFolder(a.email, role);
        if (f) nav.appendChild(sideItem(`role:${role}@@${a.email}`, { label: ROLE_LABEL[role], icon: ICON[role], level: 1 }));
      }
      folderTree(nav, a.email, 1);
    }
    const more = sideItem("more", { label: "Altro…", icon: ICON.more });
    more.onclick = () => openSidebarPicker();
    more.oncontextmenu = null;
    more.classList.add("muted");
    nav.appendChild(more);
  }

  // Recenti
  const recents = ui.recents.filter((k) => !favs.includes(k) && !k.startsWith("role:inbox") && state.folders.some((f) => k === viewKey({ account: f.account, folder: f.name }))).slice(0, 5);
  if (recents.length && sectionHead(nav, "recents", "Recenti")) {
    for (const k of recents) nav.appendChild(sideItem(k, { label: keyLabel(k, true) }));
  }
}

function rememberRecent(v) {
  const k = viewKey(v);
  if (!v.account || k.startsWith("role:")) return;
  ui.recents = [k, ...ui.recents.filter((x) => x !== k)].slice(0, 10);
  saveUi();
}

async function setFavorite(key, on) {
  const favs = (S().sidebar_favorites || []).filter((k) => k !== key);
  if (on) favs.push(key);
  S().sidebar_favorites = favs;
  await saveSettings();
  renderFolders();
}

function sidebarMenu(x, y, key, isFav) {
  const m = $("ctx-menu");
  const favs = S().sidebar_favorites || [];
  const pinned = favs.includes(key);
  const items = [];
  if (key !== "role:inbox" && !key.startsWith("view:") && !key.startsWith("smart:")) {
    items.push(pinned ? ["Rimuovi dalla barra laterale", () => setFavorite(key, false)] : ["Sposta nella barra laterale", () => setFavorite(key, true)]);
    if (pinned) {
      const i = favs.indexOf(key);
      if (i > 0) items.push(["Sposta su", () => moveFavorite(key, -1)]);
      if (i < favs.length - 1) items.push(["Sposta giù", () => moveFavorite(key, 1)]);
    }
  }
  const v = keyView(key);
  if (v.account || v.role) items.push(["Segna tutto come letto", () => markFolderRead(v)]);
  if (key.startsWith("smart:")) {
    const f = (S().smart_folders || []).find((x) => x.id === key.slice(6));
    items.push(
      ["Rinomina", async () => {
        const name = prompt("Nome della cartella smart:", f.name);
        if (!name) return;
        f.name = name;
        await saveSettings();
        renderFolders();
      }],
      ["Modifica ricerca", async () => {
        const q = prompt("Ricerca (es. from:mario has:attachment fattura):", f.query);
        if (!q) return;
        f.query = q;
        await saveSettings();
        if (state.view.smart === f.id) loadThreads();
      }],
      ["Elimina cartella smart", async () => {
        S().smart_folders = (S().smart_folders || []).filter((x) => x.id !== f.id);
        S().sidebar_favorites = (S().sidebar_favorites || []).filter((k) => k !== key);
        await saveSettings();
        if (state.view.smart === f.id) openView({ account: null, folder: null, role: "inbox" });
        else renderFolders();
      }]
    );
  }
  // Cartelle IMAP: crea, rinomina, elimina, svuota.
  if (v.account && !key.startsWith("smart:") && !key.startsWith("view:")) {
    const f = state.folders.find((x) => x.account === v.account && x.name === v.folder);
    const role = f?.role || v.role || "";
    const folderOp = async (action, name, newName, done) => {
      try {
        const full = await invoke("folder_action", { account: v.account, action, name, newName: newName ?? null });
        toast(done);
        await loadFolders();
        return full;
      } catch (e) {
        toast(String(e), { error: true });
      }
    };
    items.push(["Nuova cartella…", async () => {
      const n = prompt(`Nome della nuova cartella in ${acctLabel(v.account)}:`);
      if (n?.trim()) folderOp("create", "", n, "Cartella creata");
    }]);
    if (f && !SYSTEM_ROLES.includes(role) && role !== "all") {
      items.push(
        [`Nuova sottocartella in "${f.display}"…`, async () => {
          const n = prompt(`Nome della sottocartella di ${f.display}:`);
          if (n?.trim()) folderOp("create", f.name, n, "Cartella creata");
        }],
        ["Rinomina cartella…", async () => {
          const n = prompt("Nuovo nome della cartella:", f.display);
          if (!n?.trim() || n === f.display) return;
          const full = await folderOp("rename", f.name, n, "Cartella rinominata");
          if (full && state.view.folder === f.name) openView({ account: v.account, folder: full, role: null });
        }],
        ["Elimina cartella…", async () => {
          if (!confirm(`Eliminare la cartella "${f.display}" dal server? Verranno eliminati anche i messaggi che contiene. L'operazione non si può annullare.`)) return;
          await folderOp("delete", f.name, null, "Cartella eliminata");
          if (state.view.folder === f.name) openView({ account: null, folder: null, role: "inbox" });
        }]
      );
    }
    if ((role === "trash" || role === "junk") && v.folder) {
      items.push([role === "trash" ? "Svuota il Cestino…" : "Svuota la cartella Spam…", async () => {
        if (!confirm(`Eliminare definitivamente tutti i messaggi in ${ROLE_LABEL[role]} di ${acctLabel(v.account)}? L'operazione non si può annullare.`)) return;
        await folderOp("empty", v.folder, null, `${ROLE_LABEL[role]} svuotato`);
        loadThreads();
      }]);
    }
  }
  if (!items.length) return;
  m.innerHTML = "";
  for (const [label, fn] of items) {
    const b = document.createElement("button");
    b.textContent = label;
    b.onclick = () => {
      m.classList.add("hidden");
      fn();
    };
    m.appendChild(b);
  }
  m.style.left = `${x}px`;
  m.style.top = `${y}px`;
  m.classList.remove("hidden");
}
document.addEventListener("click", (e) => {
  if (e === menuOpenedBy) return;
  if (!e.target.closest("#ctx-menu")) $("ctx-menu").classList.add("hidden");
});
/** Il clic che apre un menu non deve anche chiuderlo risalendo fino al documento. */
let menuOpenedBy = null;

async function moveFavorite(key, delta) {
  const favs = [...(S().sidebar_favorites || [])];
  const i = favs.indexOf(key);
  favs.splice(i, 1);
  favs.splice(i + delta, 0, key);
  S().sidebar_favorites = favs;
  await saveSettings();
  renderFolders();
}

async function markFolderRead(v, params) {
  const p = params || { account: v.account, folder: v.folder, role: v.folder ? null : v.role, query: "" };
  const threads = await invoke("list_threads", { ...p, offset: 0, limit: 20000 });
  const todo = threads.filter((t) => t.unread);
  if (!todo.length) return toast("Nessuna conversazione da leggere");
  try {
    await invoke("mark_threads_read", { items: todo.map((t) => [t.account, t.folder, t.thread_id]) });
    toast(`${todo.length} conversazioni segnate come lette`);
  } catch (e) {
    toast(String(e), { error: true });
  }
  refreshAll();
}
$("mark-all-read").onclick = () => markFolderRead(state.view, listParams());

// File trascinati dal Finder: diventano allegati (apre un nuovo messaggio se serve).
window.__TAURI__.webview?.getCurrentWebview().onDragDropEvent((e) => {
  const { type, paths } = e.payload;
  const comp = $("composer-form");
  if (type === "enter" || type === "over") comp.classList.add("drop-files");
  else comp.classList.remove("drop-files");
  if (type !== "drop" || !paths?.length) return;
  if ($("composer").classList.contains("hidden")) openComposer({});
  state.composer.attachments.push(...paths);
  renderComposerAttachments();
  toast(paths.length > 1 ? `${paths.length} allegati aggiunti` : "Allegato aggiunto");
});

/** "Altro…": tutte le cartelle, per aprirle o fissarle (⌘ o Maiusc per fissarne più di una). */
function openSidebarPicker() {
  const dlg = $("sidebar-picker");
  const input = $("sp-filter");
  const keys = [
    ...["inbox", ...SYSTEM_ROLES.slice(1)].filter((r) => state.accounts.some((a) => roleFolder(a.email, r))).map((r) => `role:${r}`),
    ...state.folders.filter((f) => !f.role).map((f) => `f:${f.account}|${f.name}`),
  ];
  const draw = () => {
    const q = input.value.trim().toLowerCase();
    const favs = S().sidebar_favorites || [];
    const list = $("sp-list");
    list.innerHTML = "";
    for (const k of keys) {
      const label = keyLabel(k, true);
      if (q && !label.toLowerCase().includes(q)) continue;
      const el = document.createElement("div");
      el.className = "folder";
      const pinned = favs.includes(k) || k === "role:inbox";
      el.innerHTML = `<span class="ico">${keyIcon(k)}</span><span class="label">${esc(label)}</span><span class="pin ${pinned ? "on" : ""}" title="${pinned ? "Nella barra laterale" : "Sposta nella barra laterale"}">${pinned ? "✓" : "+"}</span>`;
      el.onclick = async (e) => {
        if (e.target.closest(".pin") || e.metaKey || e.shiftKey) {
          if (k !== "role:inbox") await setFavorite(k, !favs.includes(k));
          return draw();
        }
        dlg.classList.add("hidden");
        openView(keyView(k));
      };
      list.appendChild(el);
    }
  };
  input.value = "";
  input.oninput = draw;
  draw();
  dlg.classList.remove("hidden");
  input.focus();
}
$("sidebar-picker").addEventListener("click", (e) => {
  if (e.target.id === "sidebar-picker") e.currentTarget.classList.add("hidden");
});

function viewTitle() {
  const v = state.view;
  if (v.smart || v.view) return keyLabel(viewKey(v));
  if (!v.account) return ROLE_LABEL[v.role] + (multi() ? " · tutti gli account" : "");
  const f = state.folders.find((x) => x.account === v.account && x.name === v.folder);
  const base = ROLE_LABEL[f?.role] || f?.display || ROLE_LABEL[v.role] || v.folder || "";
  return multi() ? `${base} · ${acctLabel(v.account)}` : base;
}

function openView(v) {
  setPane("list");
  state.view = v;
  state.selected = null;
  $("search").value = "";
  $("search-row").classList.add("hidden");
  rememberRecent(v);
  showThread(false);
  renderFolders();
  loadThreads();
}

// ------------------------------------------------------------------ lista conversazioni
//
// A pagine (scorrimento infinito), con selezione multipla (⌘ / Maiusc clic), azioni a
// scorrimento con due dita sul trackpad, trascinamento sulle cartelle e ricerca completa:
// prima la cache locale, poi il server.

const PAGE = 100;
const tkey = (t) => `${t.account}|${t.thread_id}`;
state.multi = new Set();
state.hasMore = false;
state.pending = [];
let listSeq = 0;

function listParams() {
  const v = state.view;
  const smart = v.smart ? (S().smart_folders || []).find((f) => f.id === v.smart) : null;
  const query = [smart?.query, $("search").value].filter(Boolean).join(" ").trim();
  const view = v.view || (query && !v.account && !v.role ? "all" : null);
  return { account: v.account, folder: v.folder, role: v.folder ? null : v.role, query, view };
}

/** Selettore del tipo di Inbox: Elenco compatto o Elenco semplice. */
const INBOX_TYPES = [
  [true, "Elenco compatto", "Le email raggruppate in Persone, Notifiche e Newsletter, con le fissate e i prioritari in cima."],
  [false, "Elenco semplice", "Inbox classica: tutte le email in ordine di arrivo, dalle più recenti."],
];
function renderListHeader() {
  // Il titolo resta breve; "tutti gli account" va nella riga sotto.
  const [title, scope] = viewTitle().split(" · ");
  $("list-title").textContent = title;
  const inbox = currentRole() === "inbox";
  $("inbox-switch").classList.toggle("plain", !inbox);
  const mode = inbox ? INBOX_TYPES.find(([v]) => v === (S().smart_inbox !== false))[1] : "";
  $("inbox-mode").textContent = [mode, scope].filter(Boolean).join(" · ");
}
$("inbox-switch").onclick = (e) => {
  if (currentRole() !== "inbox") return;
  const m = $("ctx-menu");
  const r = $("inbox-switch").getBoundingClientRect();
  menuOpenedBy = e;
  m.innerHTML = `<div class="menu-title">Tipo di Inbox</div>`;
  for (const [val, title, desc] of INBOX_TYPES) {
    const b = document.createElement("button");
    b.className = "inbox-type" + ((S().smart_inbox !== false) === val ? " on" : "");
    b.innerHTML = `<span class="check">${ICON.done}</span><span><b>${esc(title)}</b><span class="muted small">${esc(desc)}</span></span>`;
    b.onclick = () => {
      m.classList.add("hidden");
      S().smart_inbox = val;
      saveSettings();
      loadThreads();
    };
    m.appendChild(b);
  }
  m.classList.remove("hidden");
  m.style.left = `${r.left}px`;
  m.style.top = `${r.bottom + 6}px`;
};
function openSearch() {
  $("search-row").classList.remove("hidden");
  $("search").focus();
}
function closeSearch() {
  const had = $("search").value;
  $("search").value = "";
  $("save-search").classList.add("hidden");
  $("search-row").classList.add("hidden");
  $("search").blur();
  if (had) loadThreads();
}
$("search-btn").onclick = openSearch;
$("search-close").onclick = closeSearch;
$("search").addEventListener("keydown", (e) => {
  if (e.key === "Escape") {
    e.stopPropagation();
    closeSearch();
  }
});

const loadThreads = async () => {
  renderListHeader();
  const seq = ++listSeq;
  const p = listParams();
  try {
    const list = await invoke("list_threads", { ...p, offset: 0, limit: PAGE });
    if (seq !== listSeq) return;
    state.threads = list;
    state.hasMore = list.length === PAGE;
  } catch (err) {
    $("messages").innerHTML = `<div class="state error">${esc(err)}</div>`;
    return;
  }
  state.multi = new Set([...state.multi].filter((k) => state.threads.some((t) => tkey(t) === k)));
  loadPending();
  renderThreads();
  // Parole libere: si cerca anche sul server (testo completo, messaggi non in cache).
  if (p.query && p.query.split(/\s+/).some((w) => w && !w.includes(":"))) {
    $("search-state").textContent = "Ricerca sul server…";
    try {
      const full = await invoke("search_remote", { ...p, limit: 300 });
      if (seq !== listSeq) return;
      state.threads = full;
      state.hasMore = false;
      renderThreads();
    } catch (_) {
      /* senza rete restano i risultati locali */
    }
    if (seq === listSeq) $("search-state").textContent = "";
  } else $("search-state").textContent = "";
};

async function loadMore() {
  if (!state.hasMore || state.loadingMore) return;
  state.loadingMore = true;
  const seq = listSeq;
  try {
    const more = await invoke("list_threads", { ...listParams(), offset: state.threads.length, limit: PAGE });
    if (seq !== listSeq) return;
    const have = new Set(state.threads.map(tkey));
    state.threads.push(...more.filter((t) => !have.has(tkey(t))));
    state.hasMore = more.length === PAGE;
    renderThreads();
  } finally {
    state.loadingMore = false;
  }
}
$("messages").addEventListener("scroll", () => {
  const b = $("messages");
  if (b.scrollTop + b.clientHeight > b.scrollHeight - 400) loadMore();
});

async function loadPending() {
  const inbox = currentRole() === "inbox" && !$("search").value;
  state.pending = inbox && S().gatekeeper ? await invoke("pending_senders").catch(() => []) : [];
  renderGatekeeperBanner();
}

$("search").addEventListener("input", debounce(loadThreads, 250));
$("search").addEventListener("input", () => $("save-search").classList.toggle("hidden", !$("search").value.trim()));
$("save-search").onclick = async () => {
  const q = [listParams().query].join(" ").trim();
  if (!q) return;
  const name = prompt("Nome della cartella smart:", $("search").value.trim());
  if (!name) return;
  const id = "sf" + Date.now();
  S().smart_folders = [...(S().smart_folders || []), { id, name, query: q }];
  await saveSettings();
  $("search").value = "";
  $("save-search").classList.add("hidden");
  openView({ account: null, folder: null, role: null, view: "all", smart: id });
};

function currentRole() {
  const v = state.view;
  if (v.view || v.smart) return "";
  if (!v.account || !v.folder) return v.role;
  return state.folders.find((x) => x.account === v.account && x.name === v.folder)?.role || "";
}

const SWIPE = {
  done: ["Fatto", "#16a34a"], archive: ["Archivia", "#16a34a"], trash: ["Elimina", "#dc2626"],
  pin: ["Fissa", "#ea580c"], snooze: ["Posticipa", "#7c3aed"], read: ["Letto/non letto", "#2563eb"], none: ["", ""],
};

function threadRow(t) {
  const el = document.createElement("div");
  const sel = state.selected;
  const active = (sel && sel.account === t.account && sel.thread_id === t.thread_id) || state.multi.has(tkey(t));
  el.className = "msg" + (t.unread ? " unread" : "") + (active ? " active" : "") + (state.multi.has(tkey(t)) ? " picked" : "");
  el.dataset.key = tkey(t);
  el.appendChild(acctAvatar(t.from_name, t.from_email, t.account));
  const isSent = currentRole() === "sent";
  const who = isSent ? "A: " + (t.participants.join(", ") || "") : t.participants.slice(0, 3).join(", ") || t.from_email;
  const badges =
    (t.priority ? `<span class="tb prio" title="Mittente prioritario">★</span>` : "") +
    (t.muted ? `<span class="tb" title="Conversazione silenziata">${ICON.mute}</span>` : "") +
    (t.snoozed_until ? `<span class="tb snz" title="Posticipata">${ICON.snooze}${fmtDate(t.snoozed_until)}</span>` : "") +
    (t.flagged ? `<span class="tb pin" title="Fissata">${ICON.pin}</span>` : "");
  el.insertAdjacentHTML(
    "beforeend",
    `<div class="from">${esc(who)}${t.count > 1 ? `<span class="n">${t.count}</span>` : ""}</div>
     <div class="date">${t.has_attachments ? "📎 " : ""}${t.snoozed_until ? "" : fmtDate(t.date)}${badges}</div>
     <div class="subject">${esc(t.subject)}${t.preview ? `<span class="pv-inline"> — ${esc(t.preview)}</span>` : ""}</div>
     ${t.preview && (S().preview_lines ?? 1) > 0 ? `<div class="pv">${esc(t.preview)}</div>` : ""}`
  );
  el.onclick = (e) => {
    if (e.metaKey || e.ctrlKey || e.shiftKey) return pick(t, e.shiftKey);
    state.multi.clear();
    openThread(t);
  };
  el.oncontextmenu = (e) => {
    e.preventDefault();
    if (!state.multi.has(tkey(t))) {
      state.multi = new Set([tkey(t)]);
      renderThreads();
    }
    threadMenu(e.clientX, e.clientY);
  };
  // Trascinamento sulle cartelle della barra laterale.
  el.draggable = true;
  el.ondragstart = (e) => {
    const keys = state.multi.has(tkey(t)) ? [...state.multi] : [tkey(t)];
    e.dataTransfer.setData("sail/threads", JSON.stringify(keys));
    e.dataTransfer.effectAllowed = "move";
    const ghost = document.createElement("div");
    ghost.className = "drag-ghost";
    ghost.textContent = keys.length > 1 ? `${keys.length} conversazioni` : t.subject;
    document.body.appendChild(ghost);
    e.dataTransfer.setDragImage(ghost, 10, 10);
    setTimeout(() => ghost.remove(), 0);
  };
  attachSwipe(el, t);
  return el;
}

/** Selezione multipla: ⌘ clic aggiunge/toglie, Maiusc clic seleziona l'intervallo. */
function pick(t, range) {
  const k = tkey(t);
  if (state.selected && !state.multi.size) state.multi.add(`${state.selected.account}|${state.selected.thread_id}`);
  if (range && state.lastPick) {
    const keys = state.threads.map(tkey);
    const [a, b] = [keys.indexOf(state.lastPick), keys.indexOf(k)].sort((x, y) => x - y);
    if (a >= 0) keys.slice(a, b + 1).forEach((x) => state.multi.add(x));
  } else if (state.multi.has(k)) state.multi.delete(k);
  else state.multi.add(k);
  state.lastPick = k;
  state.selected = null;
  renderThreads();
  renderBulk();
}

/** Azioni a scorrimento: due dita sul trackpad verso sinistra o destra. */
function attachSwipe(el, t) {
  let dx = 0;
  let timer = null;
  el.addEventListener(
    "wheel",
    (e) => {
      if (Math.abs(e.deltaX) <= Math.abs(e.deltaY)) return;
      e.preventDefault();
      dx -= e.deltaX;
      const dir = dx < 0 ? "left" : "right";
      const act = S()[`swipe_${dir}`] || "none";
      if (act === "none") return;
      const [label, color] = SWIPE[act];
      el.style.transform = `translateX(${Math.max(-160, Math.min(160, dx))}px)`;
      el.style.boxShadow = `${dx < 0 ? "" : "-"}2000px 0 0 ${color} inset`;
      el.dataset.swipe = Math.abs(dx) > 110 ? label : "";
      clearTimeout(timer);
      timer = setTimeout(async () => {
        const go = Math.abs(dx) > 110;
        el.style.transform = "";
        el.style.boxShadow = "";
        el.dataset.swipe = "";
        dx = 0;
        if (go) await swipeAction(act, t);
      }, 140);
    },
    { passive: false }
  );
}

async function swipeAction(act, t) {
  const sel = { account: t.account, folder: t.folder, thread_id: t.thread_id };
  if (act === "snooze") {
    const r = $("messages").querySelector(`[data-key="${CSS.escape(tkey(t))}"]`)?.getBoundingClientRect();
    return snoozeMenu(r ? r.left + 40 : 200, r ? r.bottom : 200, [sel]);
  }
  const action = act === "pin" ? (t.flagged ? "unpin" : "pin") : act === "read" ? (t.unread ? "read" : "unread") : act;
  try {
    await runAction(sel, action);
    if (action === "pin" || action === "unpin") t.flagged = action === "pin";
    if (action === "read" || action === "unread") t.unread = action === "unread";
    renderThreads();
  } catch (e) {
    toast(String(e), { error: true });
  }
}

function groupedSections(list) {
  const s = S();
  const smart = s.smart_inbox && currentRole() === "inbox" && !$("search").value;
  if (!smart) return [[null, null, list]];
  const out = [];
  const pinned = list.filter((t) => t.flagged);
  const rest = list.filter((t) => !t.flagged);
  if (pinned.length) out.push(["pinned", "Fissate", pinned]);
  const prio = rest.filter((t) => t.priority);
  if (prio.length) out.push(["priority", "Priorità", prio]);
  const others = rest.filter((t) => !t.priority);
  const cats = [["people", "Persone"]];
  if (s.smart_notifications) cats.push(["notification", "Notifiche"]);
  if (s.smart_newsletters) cats.push(["newsletter", "Newsletter"]);
  const catOf = (t) => (cats.some(([c]) => c === t.category) ? t.category : "people");
  for (const [cat, label] of cats) out.push([cat, label, others.filter((t) => catOf(t) === cat)]);
  return out.filter(([, , items]) => items.length);
}

function renderThreads() {
  const box = $("messages");
  const top = box.scrollTop;
  // Mittenti nuovi (Gatekeeper): stanno nel riquadro in alto, non nella lista.
  const list = state.threads.filter((t) => !t.pending);
  box.innerHTML = "";
  if (!list.length) {
    box.innerHTML = `<div class="state">${$("search").value ? "Nessun risultato" : state.syncing ? "Sincronizzazione in corso…" : state.view.view === "snoozed" ? "Nessuna conversazione posticipata" : "Nessun messaggio"}</div>`;
    return;
  }
  const s = S();
  for (const [cat, label, items] of groupedSections(list)) {
    if (cat) {
      const collapsed = state.collapsed.has(cat) || (cat === "newsletter" && s.collapse_newsletters && !state.collapsed.has("!newsletter"));
      const unread = items.filter((t) => t.unread);
      const head = document.createElement("div");
      head.className = `group-title ${cat}`;
      head.innerHTML = `<span><span class="dot"></span>${label}</span><span class="muted">${unread.length ? unread.length + " non letti · " : ""}${items.length}${collapsed ? " ▸" : " ▾"}</span>`;
      if (unread.length) {
        const all = document.createElement("button");
        all.className = "link small mark-all";
        all.textContent = "Segna come letti";
        all.onclick = async (e) => {
          e.stopPropagation();
          for (const t of unread) {
            await invoke("thread_action", { account: t.account, folder: t.folder, threadId: t.thread_id, action: "read" }).catch(() => {});
            t.unread = false;
          }
          renderThreads();
          loadFolders();
        };
        head.lastElementChild.prepend(all);
      }
      head.onclick = () => {
        if (cat === "newsletter" && s.collapse_newsletters) {
          state.collapsed.has("!newsletter") ? state.collapsed.delete("!newsletter") : state.collapsed.add("!newsletter");
        } else {
          state.collapsed.has(cat) ? state.collapsed.delete(cat) : state.collapsed.add(cat);
        }
        renderThreads();
      };
      box.appendChild(head);
      if (collapsed) continue;
    }
    items.forEach((t) => box.appendChild(threadRow(t)));
  }
  if (state.hasMore) box.insertAdjacentHTML("beforeend", `<div class="state small">Caricamento…</div>`);
  box.scrollTop = top;
}

function renderGatekeeperBanner() {
  const b = $("gatekeeper");
  const n = state.pending.length;
  b.classList.toggle("hidden", !n);
  if (!n) return;
  b.innerHTML = `<span>${ICON.gate}</span><span><b>${n} ${n === 1 ? "nuovo mittente" : "nuovi mittenti"}</b> in attesa di approvazione</span>`;
  b.onclick = showGatekeeper;
}

function showGatekeeper() {
  state.selected = null;
  state.multi.clear();
  renderThreads();
  showThread(true);
  $("reader-toolbar").classList.add("hidden");
  $("r-subject").textContent = "Gatekeeper";
  const box = $("thread");
  box.innerHTML = `<p class="muted">Questi mittenti ti scrivono per la prima volta. Accetta per vederli in Posta in arrivo, blocca per spostare i loro messaggi nel Cestino.</p>`;
  for (const p of state.pending) {
    const r = document.createElement("div");
    r.className = "gate-row";
    r.appendChild(avatar(p.name, p.email));
    r.insertAdjacentHTML("beforeend", `<div class="who"><div class="strong">${esc(p.name || p.email)}</div><div class="muted small">${esc(p.email)} · ${p.count} ${p.count === 1 ? "messaggio" : "messaggi"}</div></div>`);
    for (const [label, status, cls] of [["Accetta", "allowed", "primary"], ["Blocca", "blocked", "danger"]]) {
      const btn = document.createElement("button");
      btn.className = cls;
      btn.textContent = label;
      btn.onclick = async () => {
        await invoke("sender_action", { email: p.email, status });
        state.pending = state.pending.filter((x) => x.email !== p.email);
        r.remove();
        renderGatekeeperBanner();
        loadThreads();
        if (!state.pending.length) showThread(false);
      };
      r.appendChild(btn);
    }
    box.appendChild(r);
  }
}

// ------------------------------------------------------------------ lettura conversazione

// Schermo stretto (iPhone): una colonna alla volta, cartelle / elenco / conversazione.
// Il menu (cartelle) è un pannello che scorre sopra l'elenco.
function setPane(p) {
  $("app").dataset.pane = p;
}
document.addEventListener("click", (e) => {
  const b = e.target.closest(".m-back");
  if (b) setPane(b.dataset.pane);
});
$("drawer-scrim").onclick = () => setPane("list");
// Gesti: dal bordo sinistro si apre il menu (o si torna all'elenco), verso sinistra si chiude.
let edgeTouch = null;
document.addEventListener("touchstart", (e) => {
  const t = e.touches[0];
  edgeTouch = narrow.matches && e.touches.length === 1 && !e.target.closest(".modal, .setup, .ctx-menu") ? { x: t.clientX, y: t.clientY } : null;
}, { passive: true });
document.addEventListener("touchend", (e) => {
  if (!edgeTouch) return;
  const t = e.changedTouches[0];
  const dx = t.clientX - edgeTouch.x;
  const horizontal = Math.abs(dx) > 60 && Math.abs(dx) > 2 * Math.abs(t.clientY - edgeTouch.y);
  const fromEdge = edgeTouch.x < 28;
  edgeTouch = null;
  if (!horizontal) return;
  const pane = $("app").dataset.pane || "list";
  if (pane === "sidebar" && dx < 0) setPane("list");
  else if (fromEdge && dx > 0 && pane !== "sidebar") setPane(pane === "reader" ? "list" : "sidebar");
}, { passive: true });

function showThread(on) {
  // Un aggiornamento in background non deve chiudere il menu aperto.
  if (on) setPane("reader");
  else if ($("app").dataset.pane === "reader") setPane("list");
  $("bulk").classList.add("hidden");
  $("reader-empty").classList.toggle("hidden", on);
  $("reader-content").classList.toggle("hidden", !on);
  $("reader-toolbar").classList.remove("hidden");
}

// Conversazioni già aperte o precaricate: tornandoci si mostrano subito.
const threadCache = new Map();
const THREAD_CACHE_MAX = 60;
const msgsSig = (msgs) => msgs.map((m) => `${m.folder}:${m.uid}`).join(",");
function cacheThread(t, msgs) {
  const k = tkey(t);
  threadCache.delete(k);
  threadCache.set(k, msgs);
  while (threadCache.size > THREAD_CACHE_MAX) threadCache.delete(threadCache.keys().next().value);
}

/** Aggiorna solo la riga selezionata e quella di prima, senza ridisegnare l'elenco. */
function markRows(t) {
  const box = $("messages");
  box.querySelectorAll(".msg.active").forEach((el) => {
    if (!state.multi.has(el.dataset.key)) el.classList.remove("active");
  });
  const row = box.querySelector(`.msg[data-key="${CSS.escape(tkey(t))}"]`);
  if (!row) return;
  row.classList.add("active");
  row.classList.toggle("unread", !!t.unread);
  row.scrollIntoView({ block: "nearest" });
}

async function openThread(t) {
  state.selected = { account: t.account, folder: t.folder, thread_id: t.thread_id };
  const isSel = () => {
    const sel = state.selected;
    return sel && sel.thread_id === t.thread_id && sel.account === t.account;
  };
  const box = $("messages");
  if (t.unread && S().mark_read_on_open) {
    // Cambiano anche i conteggi dei gruppi: qui serve ridisegnare l'elenco.
    t.unread = false;
    renderThreads();
  } else if (!state.multi.size && box.querySelector(".msg.picked")) renderThreads();
  markRows(t);
  const cached = threadCache.get(tkey(t));
  if (cached) {
    state.thread = cached;
    renderThread(t);
  }
  try {
    const msgs = await invoke("get_thread", { account: t.account, folder: t.folder, threadId: t.thread_id, open: true });
    cacheThread(t, msgs);
    if (!isSel()) return;
    // Se la cache era già uguale non si ridisegna: niente sfarfallio.
    const same = cached && msgsSig(cached) === msgsSig(msgs);
    state.thread = msgs;
    if (!same) renderThread(t);
    prefetchAround(t);
  } catch (err) {
    if (isSel()) toast(String(err), { error: true });
  }
}

// Precarica le conversazioni vicine (sopra e sotto) mentre si legge quella aperta.
let prefetchTimer = null;
function prefetchAround(t) {
  clearTimeout(prefetchTimer);
  prefetchTimer = setTimeout(async () => {
    const i = state.threads.findIndex((x) => x.account === t.account && x.thread_id === t.thread_id);
    if (i < 0) return;
    for (const j of [i + 1, i - 1, i + 2, i + 3]) {
      const n = state.threads[j];
      if (!n || threadCache.has(tkey(n))) continue;
      const sel = state.selected;
      if (!sel || sel.thread_id !== t.thread_id) return; // l'utente è già andato altrove
      try {
        cacheThread(n, await invoke("get_thread", { account: n.account, folder: n.folder, threadId: n.thread_id, open: false }));
      } catch (_) {
        /* il precaricamento può fallire senza conseguenze */
      }
    }
  }, 120);
}

function renderThread(t) {
  showThread(true);
  $("r-subject").textContent = state.thread.at(-1)?.subject || t.subject;
  $("flag-label").textContent = t.flagged ? "Togli" : "Fissa";
  const box = $("thread");
  box.innerHTML = "";
  state.thread.forEach((m, i) => {
    const last = i === state.thread.length - 1;
    box.appendChild(messageCard(m, !last && m.seen));
  });
  const scroll = $("thread-scroll");
  requestAnimationFrame(() => {
    const cards = box.querySelectorAll(".card");
    const target = cards[cards.length - 1];
    scroll.scrollTop = cards.length > 1 && target ? target.offsetTop - 60 : 0;
  });
}

function blockImages(html) {
  return html.replace(/(<img\b[^>]*?)\ssrc=(["'])(https?:)/gi, "$1 data-blocked-src=$2$3");
}

function messageCard(m, collapsed) {
  const card = document.createElement("div");
  card.className = "card" + (collapsed ? " collapsed" : "");
  const head = document.createElement("div");
  head.className = "card-head";
  head.appendChild(acctAvatar(m.from_name, m.from_email, m.account));
  const to = m.to.join(", ") + (m.cc.length ? " · Cc: " + m.cc.join(", ") : "");
  head.insertAdjacentHTML(
    "beforeend",
    `<div class="who"><div><span class="strong">${esc(m.from_name || m.from_email)}</span> <span class="muted small">${m.from_name ? esc(m.from_email) : ""}</span></div>
      <div class="muted small">A: ${esc(to)}</div>
      <div class="snippet small">${esc((m.text || "").replace(/\s+/g, " ").slice(0, 140))}</div></div>
     <div class="when">${fmtDate(m.date, true)}</div>`
  );
  if (m.unsubscribe_url || m.unsubscribe_mailto) {
    const u = document.createElement("button");
    u.className = "unsub";
    u.textContent = "Disiscriviti";
    u.title = "Smetti di ricevere questa newsletter";
    u.onclick = (e) => {
      e.stopPropagation();
      doUnsubscribe(m, u);
    };
    head.querySelector(".when").before(u);
  }
  // Azioni sul singolo messaggio (le altre della barra valgono per tutta la conversazione).
  const more = document.createElement("button");
  more.className = "tb-icon msg-more";
  more.title = "Azioni su questo messaggio";
  more.innerHTML = ICON.more;
  more.onclick = (e) => {
    e.stopPropagation();
    const r = more.getBoundingClientRect();
    popupMenu(r.left, r.bottom + 4, [
      ["Rispondi", () => replyTo(m, "reply")],
      ["Rispondi a tutti", () => replyTo(m, "replyall")],
      ["Inoltra", () => replyTo(m, "forward")],
      "-",
      [m.seen ? "Segna come non letto" : "Segna come letto", () => messageAct(m, m.seen ? "unread" : "read")],
      ["Sposta in…", () => openMovePicker([{ account: m.account, folder: m.folder }], (f) => messageAct(m, "move:" + f))],
      ["Archivia", () => messageAct(m, "archive")],
      ["Elimina messaggio", () => messageAct(m, "trash")],
    ]);
  };
  head.querySelector(".when").after(more);
  head.onclick = () => {
    card.classList.toggle("collapsed");
    if (!card.classList.contains("collapsed")) fitFrame(card.querySelector("iframe"));
  };
  card.appendChild(head);

  const key = `${m.account}|${m.folder}|${m.uid}`;
  const remoteOk = S().load_remote_images || state.showImages.has(key);
  const hasRemote = /<img\b[^>]*\ssrc=["']https?:/i.test(m.html);
  if (!remoteOk && hasRemote) {
    const banner = document.createElement("div");
    banner.className = "img-banner";
    banner.innerHTML = `<span>🖼 Immagini remote bloccate per privacy.</span>`;
    const b = document.createElement("button");
    b.className = "link";
    b.textContent = "Mostra immagini";
    b.onclick = () => {
      state.showImages.add(key);
      card.replaceWith(messageCard(m, false));
    };
    banner.appendChild(b);
    card.appendChild(banner);
  }

  const body = document.createElement("div");
  body.className = "card-body";
  const frame = document.createElement("iframe");
  // WebKit (macOS, iOS) non esegue nemmeno i nostri listener (clic sui link, "•••") in un frame
  // senza allow-scripts. Gli script contenuti nella mail restano bloccati dalla CSP qui sotto.
  frame.setAttribute("sandbox", "allow-same-origin allow-scripts");
  frame.setAttribute("referrerpolicy", "no-referrer");
  const html = remoteOk ? m.html : blockImages(m.html);
  frame.srcdoc = `<!doctype html><html><head><meta http-equiv="Content-Security-Policy" content="script-src 'none'; object-src 'none'; frame-src 'none'; form-action 'none'"><meta charset="utf-8"><base target="_blank">
    <style>body{font-family:-apple-system,Helvetica,sans-serif;font-size:14px;line-height:1.5;color:#1d1f23;margin:16px;word-wrap:break-word;overflow-y:hidden}
    img{max-width:100%;height:auto}blockquote{border-left:3px solid #d1d5db;margin:0;padding-left:12px;color:#555}pre{white-space:pre-wrap}</style>
    </head><body>${html}</body></html>`;
  frame.onload = () => {
    const doc = frame.contentDocument;
    if (!doc) return;
    linkify(doc);
    collapseQuotes(doc, frame);
    fitFrame(frame);
    doc.querySelectorAll("img").forEach((img) => img.addEventListener("load", () => fitFrame(frame)));
    doc.addEventListener("click", (e) => {
      const a = e.target.closest?.("a[href], area[href]");
      if (!a) return;
      e.preventDefault();
      const href = a.getAttribute("href");
      if (/^mailto:/i.test(href)) openComposer({ to: decodeURIComponent(href.slice(7).split("?")[0]) });
      else if (/^https?:/i.test(href)) openUrl(href).catch((err) => toast(String(err), { error: true }));
    });
  };
  body.appendChild(frame);
  card.appendChild(body);

  const att = document.createElement("div");
  att.className = "attachments";
  for (const a of m.attachments) {
    const chip = document.createElement("span");
    chip.className = "chip";
    chip.innerHTML = `📎 ${esc(a.name)} <span class="muted">${fmtSize(a.size)}</span>`;
    if (/^(image\/|application\/pdf|text\/)/.test(a.mime) || /\.(png|jpe?g|gif|webp|heic|pdf|txt|csv)$/i.test(a.name)) {
      const pv = document.createElement("button");
      pv.textContent = "Anteprima";
      pv.onclick = () => previewAttachment(m, a);
      chip.appendChild(pv);
    }
    const open = document.createElement("button");
    open.textContent = "Apri";
    open.onclick = () => invoke("open_attachment", { account: m.account, folder: m.folder, uid: m.uid, index: a.index }).catch((e) => toast(String(e), { error: true }));
    const save = document.createElement("button");
    save.textContent = "Salva";
    save.onclick = async () => {
      const path = await dialog.save({ defaultPath: a.name });
      if (!path) return;
      try {
        await invoke("save_attachment", { account: m.account, folder: m.folder, uid: m.uid, index: a.index, path });
        toast("Allegato salvato");
      } catch (e) {
        toast(String(e), { error: true });
      }
    };
    chip.append(open, save);
    att.appendChild(chip);
  }
  card.appendChild(att);

  const actions = document.createElement("div");
  actions.className = "card-actions";
  if (m.draft_html !== undefined && m.draft_html !== null && currentRole() === "drafts") {
    const b = document.createElement("button");
    b.className = "primary";
    b.textContent = "✎ Modifica bozza";
    b.onclick = () => editDraft(m);
    actions.appendChild(b);
  }
  for (const [label, kind] of [["Rispondi", "reply"], ["Rispondi a tutti", "replyall"], ["Inoltra", "forward"]]) {
    const b = document.createElement("button");
    b.className = "reply-btn";
    b.innerHTML = ICON[kind] + esc(label);
    b.onclick = () => replyTo(m, kind);
    actions.appendChild(b);
  }
  card.appendChild(actions);
  return card;
}

/** Indirizzi web scritti come testo semplice: diventano link cliccabili. */
function linkify(doc) {
  const re = /\b(?:https?:\/\/|www\.)[^\s<>"]+/gi;
  const walker = doc.createTreeWalker(doc.body, NodeFilter.SHOW_TEXT);
  const nodes = [];
  while (walker.nextNode()) {
    const n = walker.currentNode;
    if (/https?:\/\/|www\./i.test(n.data) && !n.parentElement.closest("a, style, script, textarea")) nodes.push(n);
  }
  for (const n of nodes) {
    const out = doc.createDocumentFragment();
    let last = 0;
    for (const hit of n.data.matchAll(re)) {
      // La punteggiatura finale (e la parentesi non aperta nell'indirizzo) non fa parte del link.
      let url = hit[0].replace(/[.,;:!?'*\]]+$/, "");
      if (url.endsWith(")") && !url.includes("(")) url = url.replace(/\)+[.,;:!?]*$/, "");
      const a = doc.createElement("a");
      a.href = /^www\./i.test(url) ? "https://" + url : url;
      a.textContent = url;
      out.append(n.data.slice(last, hit.index), a);
      last = hit.index + url.length;
    }
    out.append(n.data.slice(last));
    n.replaceWith(out);
  }
}

/** Testo citato compresso dietro un pulsante "•••", come nei client moderni. */
function collapseQuotes(doc, frame) {
  const all = [...doc.querySelectorAll(".gmail_quote, .yahoo_quoted, blockquote, #divRplyFwdMsg, #appendonsend")];
  const tops = all.filter((n) => !all.some((o) => o !== n && o.contains(n)));
  if (!tops.length) return;
  const style = doc.createElement("style");
  style.textContent = ".sail-q{display:none}.sail-more{display:inline-block;margin:6px 0;padding:0 8px;border:1px solid #d1d5db;border-radius:6px;background:#f3f4f6;color:#555;cursor:pointer;font:600 12px/18px -apple-system,sans-serif;letter-spacing:2px}";
  doc.head.appendChild(style);
  for (const q of tops) {
    const hidden = [q];
    // "Il ... ha scritto:" / "On ... wrote:" subito prima della citazione.
    const prev = q.previousElementSibling;
    if (prev && /(scritto|wrote|escribió|a écrit|schrieb)\s*:\s*$/i.test(prev.textContent.trim())) hidden.push(prev);
    // Outlook: tutto quello che segue l'intestazione della risposta.
    if (q.id === "divRplyFwdMsg" || q.id === "appendonsend") {
      let n = q.nextElementSibling;
      while (n) {
        hidden.push(n);
        n = n.nextElementSibling;
      }
    }
    hidden.forEach((n) => n.classList.add("sail-q"));
    const btn = doc.createElement("div");
    btn.className = "sail-more";
    btn.textContent = "•••";
    btn.title = "Mostra il testo citato";
    btn.onclick = () => {
      const show = hidden[0].classList.contains("sail-q");
      hidden.forEach((n) => n.classList.toggle("sail-q", !show));
      fitFrame(frame);
    };
    hidden[0].before(btn);
  }
}

async function previewAttachment(m, a) {
  try {
    const d = await invoke("attachment_data", { account: m.account, folder: m.folder, uid: m.uid, index: a.index });
    const mime = d.mime === "application/octet-stream" ? a.mime : d.mime;
    const url = `data:${mime};base64,${d.data}`;
    const box = $("preview-body");
    $("preview-title").textContent = d.name;
    if (mime.startsWith("image/")) box.innerHTML = `<img src="${url}" alt="">`;
    else if (mime === "application/pdf") {
      const bytes = Uint8Array.from(atob(d.data), (c) => c.charCodeAt(0));
      box.innerHTML = `<iframe src="${URL.createObjectURL(new Blob([bytes], { type: "application/pdf" }))}"></iframe>`;
    } else box.innerHTML = `<pre>${esc(new TextDecoder().decode(Uint8Array.from(atob(d.data), (c) => c.charCodeAt(0))))}</pre>`;
    $("preview-open").onclick = () => invoke("open_attachment", { account: m.account, folder: m.folder, uid: m.uid, index: a.index });
    $("preview").classList.remove("hidden");
  } catch (e) {
    toast(String(e), { error: true });
  }
}
$("preview-close").onclick = () => $("preview").classList.add("hidden");
$("preview").addEventListener("click", (e) => e.target.id === "preview" && $("preview").classList.add("hidden"));

async function doUnsubscribe(m, btn) {
  if (!confirm(`Disiscriversi dalle email di ${m.from_name || m.from_email}?`)) return;
  btn.disabled = true;
  try {
    const r = await invoke("unsubscribe", { account: m.account, folder: m.folder, uid: m.uid });
    if (r.done) {
      btn.textContent = "Disiscritto";
      toast("Disiscrizione inviata");
    } else if (r.url) {
      openUrl(r.url);
      btn.disabled = false;
      toast("Completa la disiscrizione nella pagina che si è aperta");
    }
  } catch (e) {
    btn.disabled = false;
    toast(String(e), { error: true });
  }
}

function printThread() {
  const msgs = state.thread;
  if (!msgs.length) return;
  const html =
    `<div class="head"><h1>${esc(msgs.at(-1).subject)}</h1></div>` +
    msgs
      .map(
        (m) => `<div class="msg"><div class="head"><div><b>${esc(m.from_name || m.from_email)}</b> &lt;${esc(m.from_email)}&gt;</div>
          <div>A: ${esc(m.to.join(", "))}${m.cc.length ? " · Cc: " + esc(m.cc.join(", ")) : ""}</div><div>${esc(fmtDate(m.date, true))}</div></div>${m.html}</div>`
      )
      .join("");
  invoke("print_html", { html }).catch((e) => toast(String(e), { error: true }));
}

function fitFrame(frame) {
  const doc = frame?.contentDocument;
  if (!doc?.body) return;
  frame.style.height = Math.max(60, doc.documentElement.scrollHeight) + "px";
}

// ------------------------------------------------------------------ azioni

async function act(kind, ev) {
  if (state.multi.size > 1) return bulkAct(kind, ev);
  const sel = state.selected;
  if (!sel) return;
  const t = state.threads.find((x) => x.account === sel.account && x.thread_id === sel.thread_id);
  const last = state.thread.at(-1);
  if (kind === "reply" || kind === "replyall" || kind === "forward") return last && replyTo(last, kind);
  if (kind === "move") return openMovePicker();
  if (kind === "print") return printThread();
  if (kind === "snooze") return snoozeMenu(...menuPos(ev), [sel]);
  if (kind === "more") return threadMenu(...menuPos(ev), t);
  if (kind === "trash" && S().confirm_delete && !confirm("Spostare la conversazione nel cestino?")) return;
  let action = kind;
  if (kind === "flag") action = t?.flagged ? "unpin" : "pin";
  if (kind === "unread") action = t?.unread ? "read" : "unread";
  try {
    await runAction(sel, action);
    if (kind === "flag" && t) {
      t.flagged = !t.flagged;
      $("flag-label").textContent = t.flagged ? "Togli" : "Fissa";
      renderThreads();
    }
    if (kind === "unread" && t) {
      t.unread = action === "unread";
      if (t.unread) {
        state.selected = null;
        showThread(false);
      }
      renderThreads();
    }
  } catch (err) {
    toast(String(err), { error: true });
  }
}

function menuPos(ev) {
  const r = ev?.currentTarget?.getBoundingClientRect?.() || ev?.target?.getBoundingClientRect?.();
  return r ? [r.left, r.bottom + 4] : [window.innerWidth / 2 - 100, 120];
}

const MOVES = ["archive", "done", "trash", "junk", "inbox"];
const isMove = (a) => MOVES.includes(a) || a.startsWith("move:") || a.startsWith("snooze:") || a === "unsnooze";

async function runAction(sel, action) {
  await invoke("thread_action", { account: sel.account, folder: sel.folder, threadId: sel.thread_id, action });
  if (!isMove(action) || (action === "inbox" && currentRole() === "inbox")) return;
  const idx = state.threads.findIndex((x) => x.account === sel.account && x.thread_id === sel.thread_id);
  if (idx >= 0) state.threads.splice(idx, 1);
  const label =
    { archive: "Archiviata", done: "Fatto", trash: "Spostata nel cestino", junk: "Segnata come spam", unsnooze: "Tornata in Posta in arrivo" }[action] ||
    (action.startsWith("snooze:") ? "Posticipata a " + fmtDate(Number(action.slice(7)), true) : "Spostata");
  toast(label, action.startsWith("snooze:") ? { action: "Annulla", onAction: () => runAction(sel, "unsnooze").then(loadThreads) } : {});
  if (!state.selected || state.selected.thread_id !== sel.thread_id) return renderThreads();
  const next = S().after_action === "next" ? state.threads.filter((t) => !t.pending)[Math.min(idx, state.threads.length - 1)] : null;
  if (next) openThread(next);
  else {
    state.selected = null;
    showThread(false);
    renderThreads();
  }
  loadFolders();
}

document.querySelectorAll(".toolbar button[data-act]").forEach((b) => (b.onclick = (e) => act(b.dataset.act, e)));

// ------------------------------------------------------------------ menu, posticipa, selezione multipla

function popupMenu(x, y, items) {
  menuOpenedBy = window.event || null;
  const m = $("ctx-menu");
  m.innerHTML = "";
  for (const it of items) {
    if (it === "-") {
      m.insertAdjacentHTML("beforeend", `<hr>`);
      continue;
    }
    const [label, fn, hint] = it;
    const b = document.createElement("button");
    b.innerHTML = `<span>${esc(label)}</span>${hint ? `<span class="muted small">${esc(hint)}</span>` : ""}`;
    b.onclick = (e) => {
      e.stopPropagation();
      m.classList.add("hidden");
      fn();
    };
    m.appendChild(b);
  }
  m.classList.remove("hidden");
  const w = m.offsetWidth;
  const h = m.offsetHeight;
  m.style.left = `${Math.max(8, Math.min(x, innerWidth - w - 8))}px`;
  m.style.top = `${Math.max(8, Math.min(y, innerHeight - h - 8))}px`;
}

/** Date proposte per Posticipa e Invia più tardi. */
function laterOptions() {
  const at = (d, h, m = 0) => {
    const x = new Date(d);
    x.setHours(h, m, 0, 0);
    return x;
  };
  const now = new Date();
  const opts = [];
  if (now.getHours() < 17) opts.push(["Più tardi oggi", new Date(now.getTime() + 3 * 3600e3)]);
  if (now.getHours() < 18) opts.push(["Stasera", at(now, 18)]);
  const tomorrow = new Date(now.getTime() + 86400e3);
  opts.push(["Domani", at(tomorrow, 8)]);
  const sat = new Date(now);
  sat.setDate(now.getDate() + ((6 - now.getDay() + 7) % 7 || 7));
  if (now.getDay() !== 6 && now.getDay() !== 0) opts.push(["Questo weekend", at(sat, 8)]);
  const mon = new Date(now);
  mon.setDate(now.getDate() + ((8 - now.getDay()) % 7 || 7));
  opts.push(["Prossima settimana", at(mon, 8)]);
  const fmt = (d) => d.toLocaleString("it-IT", { weekday: "short", hour: "2-digit", minute: "2-digit" });
  return opts.map(([l, d]) => [l, Math.floor(d.getTime() / 1000), fmt(d)]);
}

function pickDate(title) {
  return new Promise((resolve) => {
    const dlg = $("date-dialog");
    $("date-title").textContent = title;
    const input = $("date-input");
    const d = new Date(Date.now() + 86400e3);
    d.setHours(9, 0, 0, 0);
    input.value = new Date(d.getTime() - d.getTimezoneOffset() * 60e3).toISOString().slice(0, 16);
    dlg.classList.remove("hidden");
    input.focus();
    $("date-ok").onclick = () => {
      dlg.classList.add("hidden");
      resolve(input.value ? Math.floor(new Date(input.value).getTime() / 1000) : null);
    };
    $("date-cancel").onclick = () => {
      dlg.classList.add("hidden");
      resolve(null);
    };
  });
}

function snoozeMenu(x, y, sels) {
  const run = async (ts) => {
    for (const sel of sels) await runAction(sel, "snooze:" + ts).catch((e) => toast(String(e), { error: true }));
    state.multi.clear();
    renderBulk();
  };
  popupMenu(x, y, [
    ...laterOptions().map(([l, ts, hint]) => [l, () => run(ts), hint]),
    "-",
    ["Scegli data e ora…", async () => {
      const ts = await pickDate("Posticipa fino a");
      if (ts) run(ts);
    }],
  ]);
}

function selectedThreads() {
  return state.threads.filter((t) => state.multi.has(tkey(t)));
}

/** Menu di una conversazione (clic destro o "Altro"). */
function threadMenu(x, y, t) {
  const list = t ? [t] : selectedThreads();
  if (!list.length) return;
  const one = list.length === 1 ? list[0] : null;
  const sels = list.map((t) => ({ account: t.account, folder: t.folder, thread_id: t.thread_id }));
  const each = (action) => async () => {
    for (const sel of sels) await runAction(sel, action).catch((e) => toast(String(e), { error: true }));
    state.multi.clear();
    loadThreads();
    renderBulk();
  };
  const sender = one?.from_email;
  const items = [
    ["Fatto", each("done"), "E"],
    ["Posticipa…", () => snoozeMenu(x, y, sels), "H"],
    [one?.flagged ? "Togli dalle fissate" : "Fissa", each(one?.flagged ? "unpin" : "pin"), "P"],
    [one && !one.unread ? "Segna come non letta" : "Segna come letta", each(one && !one.unread ? "unread" : "read"), "U"],
    [one?.muted ? "Riattiva notifiche" : "Silenzia conversazione", each(one?.muted ? "unmute" : "mute"), "M"],
  ];
  if (one?.snoozed_until) items.push(["Annulla posticipo", each("unsnooze")]);
  const role = currentRole();
  items.push("-", ["Archivia", each("archive")], ["Sposta in…", () => openMovePicker(sels), "V"]);
  if (role === "junk") items.push(["Non è spam", each("inbox")]);
  else if (role === "trash" || role === "archive") items.push(["Sposta in Posta in arrivo", each("inbox")]);
  if (role !== "junk") items.push(["Sposta in Spam", each("junk")]);
  items.push(["Elimina", each("trash"), "#"]);
  if (sender) {
    items.push(
      "-",
      [one.priority ? "Togli mittente prioritario" : "Mittente prioritario", async () => {
        await invoke("sender_action", { email: sender, status: one.priority ? "" : "priority" });
        loadThreads();
      }],
      ["Blocca mittente", async () => {
        if (!confirm(`Bloccare ${sender}? I suoi messaggi andranno nel Cestino.`)) return;
        await invoke("sender_action", { email: sender, status: "blocked" });
        toast("Mittente bloccato");
        loadThreads();
      }]
    );
  }
  if (one && state.selected?.thread_id === one.thread_id) items.push("-", ["Stampa…", printThread, "⌘P"]);
  popupMenu(x, y, items);
}

/** Pannello della selezione multipla nel lettore. */
function renderBulk() {
  const n = state.multi.size;
  if (n < 2) {
    $("bulk").classList.add("hidden");
    if (!state.selected) showThread(false);
    return;
  }
  $("reader-empty").classList.add("hidden");
  $("reader-content").classList.add("hidden");
  $("bulk").classList.remove("hidden");
  $("bulk-count").textContent = `${n} conversazioni selezionate`;
}
document.querySelectorAll("#bulk button[data-act]").forEach((b) => (b.onclick = (e) => bulkAct(b.dataset.act, e)));

async function bulkAct(kind, ev) {
  const list = selectedThreads();
  const sels = list.map((t) => ({ account: t.account, folder: t.folder, thread_id: t.thread_id }));
  if (kind === "snooze") return snoozeMenu(...menuPos(ev), sels);
  if (kind === "move") return openMovePicker(sels);
  if (kind === "clear") {
    state.multi.clear();
    renderThreads();
    return renderBulk();
  }
  if (kind === "trash" && S().confirm_delete && !confirm(`Spostare ${sels.length} conversazioni nel cestino?`)) return;
  const action = kind === "flag" ? (list.every((t) => t.flagged) ? "unpin" : "pin") : kind === "unread" ? (list.some((t) => t.unread) ? "read" : "unread") : kind;
  for (const sel of sels) await runAction(sel, action).catch((e) => toast(String(e), { error: true }));
  state.multi.clear();
  renderBulk();
  loadThreads();
  loadFolders();
}

/** Azione su un solo messaggio della conversazione aperta. */
async function messageAct(m, action) {
  if (action === "trash" && S().confirm_delete && !confirm("Spostare questo messaggio nel cestino?")) return;
  try {
    await invoke("message_action", { account: m.account, folder: m.folder, uid: m.uid, action });
  } catch (e) {
    return toast(String(e), { error: true });
  }
  const sel = state.selected;
  if (sel) threadCache.delete(`${sel.account}|${sel.thread_id}`);
  if (action === "read" || action === "unread") {
    m.seen = action === "read";
    toast(m.seen ? "Segnato come letto" : "Segnato come non letto");
    return loadThreads();
  }
  state.thread = state.thread.filter((x) => x !== m);
  toast({ trash: "Messaggio spostato nel cestino", archive: "Messaggio archiviato" }[action] || "Messaggio spostato");
  if (!state.thread.length) {
    state.selected = null;
    showThread(false);
  } else {
    const t = state.threads.find((x) => sel && x.account === sel.account && x.thread_id === sel.thread_id) || { subject: state.thread.at(-1).subject };
    renderThread(t);
  }
  loadThreads();
  loadFolders();
}

function openMovePicker(sels, onPick) {
  if (!sels) sels = state.multi.size > 1 ? selectedThreads().map((t) => ({ account: t.account, folder: t.folder, thread_id: t.thread_id })) : state.selected ? [state.selected] : [];
  if (!sels.length) return;
  const sel = sels[0];
  if (sels.some((s) => s.account !== sel.account)) return toast("Per spostare, seleziona conversazioni dello stesso account", { error: true });
  const folders = state.folders.filter((f) => f.account === sel.account && f.name !== sel.folder && !f.noselect);
  const render = () => {
    const q = $("move-filter").value.toLowerCase();
    const list = $("move-list");
    list.innerHTML = "";
    folders
      .filter((f) => (ROLE_LABEL[f.role] || f.name).toLowerCase().includes(q))
      .forEach((f) => {
        list.appendChild(
          folderEl({
            icon: ICON[f.role] || ICON.folder,
            label: ROLE_LABEL[f.role] || f.name,
            onClick: async () => {
              $("move-dialog").classList.add("hidden");
              if (onPick) return onPick(f.name);
              for (const s of sels) await runAction(s, "move:" + f.name).catch((e) => toast(String(e), { error: true }));
              if (sels.length > 1) {
                state.multi.clear();
                renderBulk();
                loadThreads();
                toast(`${sels.length} conversazioni spostate in ${f.display || f.name}`);
              }
            },
          })
        );
      });
  };
  $("move-filter").value = "";
  $("move-filter").oninput = render;
  render();
  $("move-dialog").classList.remove("hidden");
  $("move-filter").focus();
}
$("move-dialog").addEventListener("click", (e) => e.target.id === "move-dialog" && $("move-dialog").classList.add("hidden"));

// ------------------------------------------------------------------ composer

function signatureFor(email) {
  const id = S().default_signature?.[email];
  return (S().signatures || []).find((s) => s.id === id) || null;
}
function sigHtml(sig) {
  return sig ? `<div class="sig" data-sig="1"><br>-- <br>${sig.html}</div>` : "";
}

function fillSignatureSelect(selectedId) {
  const sel = $("c-signature");
  sel.innerHTML = `<option value="">Nessuna firma</option>` + (S().signatures || []).map((s) => `<option value="${esc(s.id)}">${esc(s.name)}</option>`).join("");
  sel.value = selectedId || "";
}

function setSignature(id) {
  const body = $("c-body");
  body.querySelector("[data-sig]")?.remove();
  const sig = (S().signatures || []).find((s) => s.id === id);
  if (!sig) return;
  const quote = body.querySelector("[data-quote]");
  const tmp = document.createElement("div");
  tmp.innerHTML = sigHtml(sig);
  const node = tmp.firstElementChild;
  quote ? body.insertBefore(node, quote) : body.appendChild(node);
}

function newDraftId(account) {
  const rnd = [...crypto.getRandomValues(new Uint8Array(12))].map((b) => b.toString(16).padStart(2, "0")).join("");
  return `${rnd}@${(account || "sail.local").split("@")[1] || "sail.local"}`;
}

function openComposer({ account, to = "", cc = "", bcc = "", subject = "", quoteHtml = "", bodyHtml = null, inReplyTo = null, references = [], title, draftId = null } = {}) {
  const from = account || state.selected?.account || state.view.account || state.accounts[0]?.email;
  state.composer = { inReplyTo, references, attachments: [], draftId: draftId || newDraftId(from), dirty: false, followUp: null, savedDraft: !!draftId };
  $("composer-title").textContent = title || "Nuovo messaggio";
  $("c-from").innerHTML = state.accounts.map((a) => `<option value="${esc(a.email)}">${esc((S().sender_names?.[a.email] || a.name || "") + " <" + a.email + ">")}</option>`).join("");
  $("c-from").value = from;
  $("c-to").value = to;
  $("c-cc").value = cc;
  $("c-bcc").value = bcc;
  $("c-cc-row").classList.toggle("hidden", !cc && !bcc);
  $("c-bcc-row").classList.toggle("hidden", !bcc);
  $("c-subject").value = subject;
  const sig = signatureFor(from);
  fillSignatureSelect(sig?.id);
  $("c-body").innerHTML = bodyHtml ?? `<div><br></div>${sigHtml(sig)}${quoteHtml ? `<div data-quote="1">${quoteHtml}</div>` : ""}`;
  $("c-error").textContent = "";
  $("c-draft-state").textContent = "";
  fillTemplateSelect();
  renderFollowUp();
  renderComposerAttachments();
  $("composer").classList.remove("hidden");
  if (to) {
    const body = $("c-body");
    body.focus();
    const r = document.createRange();
    r.setStart(body.firstChild, 0);
    r.collapse(true);
    getSelection().removeAllRanges();
    getSelection().addRange(r);
  } else $("c-to").focus();
}

$("c-from").onchange = () => setSignature(signatureFor($("c-from").value)?.id || "");
$("c-signature").onchange = () => setSignature($("c-signature").value);
$("c-show-cc").onclick = () => {
  $("c-cc-row").classList.remove("hidden");
  $("c-bcc-row").classList.remove("hidden");
  $("c-cc").focus();
};

function replyTo(m, kind) {
  const mine = myAddresses();
  const date = fmtDate(m.date, true);
  const who = esc(m.from_name || m.from_email);
  if (kind === "forward") {
    const header = `<div>---------- Messaggio inoltrato ----------<br>Da: ${who} &lt;${esc(m.from_email)}&gt;<br>Data: ${esc(date)}<br>Oggetto: ${esc(m.subject)}<br>A: ${esc(m.to.join(", "))}</div><br>`;
    return openComposer({ account: m.account, subject: /^fwd?:/i.test(m.subject) ? m.subject : "Fwd: " + m.subject, quoteHtml: header + m.html, title: "Inoltra" });
  }
  const addr = (s) => (s.match(/<([^>]+)>/)?.[1] || s).trim();
  let to = m.reply_to;
  if (mine.includes(m.from_email.toLowerCase())) to = m.to.map(addr).join(", ");
  let cc = "";
  if (kind === "replyall") {
    const others = [...m.to, ...m.cc].map(addr).filter((x) => !mine.includes(x.toLowerCase()) && x.toLowerCase() !== to.toLowerCase());
    cc = [...new Set(others)].join(", ");
  }
  const quote = S().reply_quote
    ? `<div>Il ${esc(date)}, ${who} ha scritto:</div><blockquote>${m.html}</blockquote>`
    : "";
  openComposer({
    account: m.account,
    to,
    cc,
    subject: /^re:/i.test(m.subject) ? m.subject : "Re: " + m.subject,
    quoteHtml: quote,
    inReplyTo: m.message_id,
    references: m.references,
    title: kind === "replyall" ? "Rispondi a tutti" : "Rispondi",
  });
}

function renderComposerAttachments() {
  const box = $("c-attachments");
  box.innerHTML = "";
  (state.composer?.attachments || []).forEach((p, i) => {
    const chip = document.createElement("span");
    chip.className = "chip";
    chip.textContent = "📎 " + p.split(/[\\/]/).pop();
    const rm = document.createElement("button");
    rm.textContent = "✕";
    rm.onclick = () => {
      state.composer.attachments.splice(i, 1);
      renderComposerAttachments();
    };
    chip.appendChild(rm);
    box.appendChild(chip);
  });
}
$("c-attach").onclick = async () => {
  const picked = await dialog.open({ multiple: true, directory: false });
  if (!picked) return;
  state.composer.attachments.push(...(Array.isArray(picked) ? picked : [picked]));
  renderComposerAttachments();
};

document.querySelectorAll(".editor-toolbar button").forEach((b) => {
  b.onmousedown = (e) => e.preventDefault();
  b.onclick = () => {
    const cmd = b.dataset.cmd;
    if (cmd === "createLink") {
      const url = prompt("Indirizzo del link:", "https://");
      if (url) document.execCommand("createLink", false, url);
    } else document.execCommand(cmd, false, b.dataset.arg || null);
    $("c-body").focus();
  };
});

/** Chiude il composer; se c'è qualcosa di scritto lo salva tra le bozze. */
const closeComposer = (discard = false) => {
  $("composer").classList.add("hidden");
  hideSuggest();
  clearTimeout(draftTimer);
  const c = state.composer;
  if (!c) return;
  if (discard === true) {
    if (c.savedDraft) invoke("delete_draft", { account: $("c-from").value, messageId: c.draftId }).catch(() => {});
    return;
  }
  if (c.dirty && S().draft_autosave) saveDraftNow().then(() => toast("Bozza salvata", { action: "Elimina", onAction: () => invoke("delete_draft", { account: $("c-from").value, messageId: c.draftId }) }));
};
$("composer-close").onclick = () => closeComposer();
$("c-discard").onclick = () => {
  if (!state.composer?.dirty || confirm("Eliminare questa bozza?")) closeComposer(true);
};

// Bozze salvate da sole sul server, qualche secondo dopo l'ultima modifica.
let draftTimer = null;
function composerChanged() {
  if (!state.composer) return;
  state.composer.dirty = true;
  if (!S().draft_autosave) return;
  clearTimeout(draftTimer);
  draftTimer = setTimeout(saveDraftNow, 4000);
}
async function saveDraftNow() {
  const c = state.composer;
  if (!c || !c.dirty) return;
  const { account, message } = composerPayload();
  $("c-draft-state").textContent = "Salvataggio…";
  try {
    await invoke("save_draft", { account, message });
    c.savedDraft = true;
    $("c-draft-state").textContent = "Bozza salvata " + new Date().toLocaleTimeString("it-IT", { hour: "2-digit", minute: "2-digit" });
  } catch (e) {
    $("c-draft-state").textContent = "Bozza non salvata";
  }
}
["c-to", "c-cc", "c-bcc", "c-subject"].forEach((id) => $(id).addEventListener("input", composerChanged));
$("c-body").addEventListener("input", composerChanged);

/** Riapre una bozza nel composer (stesso Message-ID: i salvataggi la sostituiscono). */
function editDraft(m) {
  const addr = (s) => s;
  openComposer({
    account: m.account,
    to: m.to.map(addr).join(", "),
    cc: m.cc.join(", "),
    bcc: (m.bcc || []).join(", "),
    subject: m.subject === "(nessun oggetto)" ? "" : m.subject,
    bodyHtml: m.draft_html || m.html,
    inReplyTo: m.references.at(-1) || null,
    references: m.references,
    title: "Bozza",
    draftId: (m.message_id || "").replace(/[<>]/g, "") || null,
  });
}

// ------------------------------------------------------------------ suggerimento contatti

let suggestFor = null;
let suggestIdx = 0;
function hideSuggest() {
  $("suggest").classList.add("hidden");
  suggestFor = null;
}
async function showSuggest(input) {
  const parts = input.value.split(/[,;]/);
  const last = parts.at(-1).trim();
  if (last.length < 1) return hideSuggest();
  const list = await invoke("suggest_contacts", { prefix: last }).catch(() => []);
  if (document.activeElement !== input || !list.length) return hideSuggest();
  const box = $("suggest");
  box.innerHTML = "";
  suggestFor = input;
  suggestIdx = 0;
  list.forEach((c, i) => {
    const el = document.createElement("div");
    el.className = "sg" + (i === 0 ? " on" : "");
    el.innerHTML = `<b>${esc(c.name || c.email)}</b> <span class="muted">${c.name ? esc(c.email) : ""}</span>`;
    el.onmousedown = (e) => {
      e.preventDefault();
      applySuggest(c);
    };
    el.dataset.value = c.name ? `${c.name.replace(/[",]/g, "")} <${c.email}>` : c.email;
    box.appendChild(el);
  });
  const r = input.getBoundingClientRect();
  box.style.left = `${r.left}px`;
  box.style.top = `${r.bottom + 2}px`;
  box.style.width = `${Math.max(260, r.width)}px`;
  box.classList.remove("hidden");
}
function applySuggest(c) {
  const input = suggestFor;
  if (!input) return;
  const value = typeof c === "string" ? c : c.name ? `${c.name.replace(/[",]/g, "")} <${c.email}>` : c.email;
  const parts = input.value.split(/[,;]/).map((x) => x.trim()).filter(Boolean);
  parts.pop();
  parts.push(value);
  input.value = parts.join(", ") + ", ";
  hideSuggest();
  composerChanged();
  input.focus();
}
for (const id of ["c-to", "c-cc", "c-bcc"]) {
  const input = $(id);
  input.setAttribute("autocomplete", "off");
  input.addEventListener("input", debounce(() => showSuggest(input), 120));
  input.addEventListener("blur", () => setTimeout(hideSuggest, 100));
  input.addEventListener("keydown", (e) => {
    if (suggestFor !== input) return;
    const items = [...$("suggest").children];
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      suggestIdx = (suggestIdx + (e.key === "ArrowDown" ? 1 : -1) + items.length) % items.length;
      items.forEach((x, i) => x.classList.toggle("on", i === suggestIdx));
    } else if (e.key === "Enter" || e.key === "Tab") {
      e.preventDefault();
      applySuggest(items[suggestIdx].dataset.value);
    } else if (e.key === "Escape") {
      e.stopPropagation();
      hideSuggest();
    }
  });
}

// ------------------------------------------------------------------ modelli

function fillTemplateSelect() {
  const sel = $("c-template");
  const list = S().templates || [];
  sel.innerHTML = `<option value="">Modelli…</option>` + list.map((t) => `<option value="${esc(t.id)}">${esc(t.name)}</option>`).join("") + `<option value="__save">+ Salva come modello…</option>`;
  sel.value = "";
}
$("c-template").onchange = async () => {
  const v = $("c-template").value;
  $("c-template").value = "";
  if (v === "__save") {
    const name = prompt("Nome del modello:", $("c-subject").value || "Modello");
    if (!name) return;
    const body = $("c-body").cloneNode(true);
    body.querySelectorAll("[data-sig],[data-quote]").forEach((n) => n.remove());
    S().templates = [...(S().templates || []), { id: "tpl" + Date.now(), name, subject: $("c-subject").value, html: body.innerHTML }];
    await saveSettings();
    fillTemplateSelect();
    return toast("Modello salvato");
  }
  const t = (S().templates || []).find((x) => x.id === v);
  if (!t) return;
  if (!$("c-subject").value && t.subject) $("c-subject").value = t.subject;
  const body = $("c-body");
  const tmp = document.createElement("div");
  tmp.innerHTML = t.html;
  const anchor = body.querySelector("[data-sig],[data-quote]");
  // Il modello va all'inizio del messaggio, prima di firma e citazione.
  if (body.firstElementChild && body.firstElementChild.textContent.trim() === "" && body.firstElementChild !== anchor) body.firstElementChild.remove();
  [...tmp.childNodes].forEach((n) => (anchor ? body.insertBefore(n, anchor) : body.appendChild(n)));
  composerChanged();
};

// ------------------------------------------------------------------ invia più tardi e follow-up

function renderFollowUp() {
  const f = state.composer?.followUp;
  const chip = $("c-followup");
  chip.classList.toggle("hidden", !f);
  if (f) chip.innerHTML = `${ICON.snooze}<span>Promemoria se nessuno risponde entro ${esc(new Date(f * 1000).toLocaleString("it-IT", { weekday: "short", day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" }))}</span><button type="button" title="Togli">✕</button>`;
  chip.querySelector("button")?.addEventListener("click", () => {
    state.composer.followUp = null;
    renderFollowUp();
  });
}

$("c-send-more").onclick = (e) => {
  const [x, y] = menuPos(e);
  const days = (n) => {
    const d = new Date(Date.now() + n * 86400e3);
    d.setHours(9, 0, 0, 0);
    return Math.floor(d.getTime() / 1000);
  };
  popupMenu(x - 160, y, [
    ...laterOptions().map(([l, ts, hint]) => ["Invia " + l.toLowerCase(), () => scheduleSend(ts), hint]),
    ["Invia più tardi…", async () => {
      const ts = await pickDate("Invia il");
      if (ts) scheduleSend(ts);
    }],
    "-",
    ["Ricordamelo se non risponde: domani", () => setFollowUp(days(1))],
    ["Ricordamelo se non risponde: tra 3 giorni", () => setFollowUp(days(3))],
    ["Ricordamelo se non risponde: tra una settimana", () => setFollowUp(days(7))],
    ["Ricordamelo se non risponde: scegli…", async () => {
      const ts = await pickDate("Promemoria se nessuno risponde entro");
      if (ts) setFollowUp(ts);
    }],
  ]);
};
function setFollowUp(ts) {
  state.composer.followUp = ts;
  renderFollowUp();
}

async function scheduleSend(ts) {
  if (!$("c-to").value.trim()) return ($("c-error").textContent = "Inserisci almeno un destinatario");
  const { account, message } = composerPayload();
  try {
    await invoke("schedule_send", { account, message, sendAt: ts, followUpAt: state.composer.followUp });
    const draft = state.composer.savedDraft ? state.composer.draftId : null;
    state.composer.dirty = false;
    closeComposer();
    if (draft) invoke("delete_draft", { account, messageId: draft }).catch(() => {});
    toast("Programmato per " + fmtDate(ts, true));
    renderFolders();
  } catch (e) {
    $("c-error").textContent = String(e);
  }
}

async function openScheduled() {
  const list = await invoke("list_scheduled").catch(() => []);
  state.selected = null;
  state.multi.clear();
  renderThreads();
  showThread(true);
  $("reader-toolbar").classList.add("hidden");
  $("r-subject").textContent = "Invii programmati";
  const box = $("thread");
  box.innerHTML = list.length ? "" : `<p class="muted">Nessun messaggio programmato.</p>`;
  for (const it of list) {
    const r = document.createElement("div");
    r.className = "gate-row";
    r.insertAdjacentHTML(
      "beforeend",
      `<div class="who"><div class="strong">${esc(it.subject || "(nessun oggetto)")}</div><div class="muted small">A: ${esc(it.to)} · ${esc(fmtDate(it.send_at, true))}${state.accounts.length > 1 ? " · da " + esc(it.account) : ""}</div>${it.error ? `<div class="error small">${esc(it.error)}</div>` : ""}</div>`
    );
    const edit = document.createElement("button");
    edit.textContent = "Modifica";
    edit.onclick = async () => {
      const v = await invoke("cancel_scheduled", { id: it.id });
      const m = v.message || {};
      openComposer({ account: v.account, to: m.to, cc: m.cc, bcc: m.bcc, subject: m.subject, bodyHtml: m.html, inReplyTo: m.in_reply_to, references: m.references || [], title: "Modifica messaggio programmato" });
      state.composer.attachments = m.attachments || [];
      renderComposerAttachments();
      openScheduled();
    };
    const del = document.createElement("button");
    del.className = "danger";
    del.textContent = "Annulla invio";
    del.onclick = async () => {
      await invoke("cancel_scheduled", { id: it.id });
      openScheduled();
      renderFolders();
    };
    r.append(edit, del);
    box.appendChild(r);
  }
}
$("composer").addEventListener("mousedown", (e) => e.target.id === "composer" && closeComposer());

function composerPayload() {
  const body = $("c-body").cloneNode(true);
  body.querySelectorAll("[data-sig],[data-quote]").forEach((n) => n.removeAttribute(n.hasAttribute("data-sig") ? "data-sig" : "data-quote"));
  const html = `<div style="font-family:-apple-system,Helvetica,Arial,sans-serif;font-size:14px">${body.innerHTML}</div>`;
  return {
    account: $("c-from").value,
    message: {
      to: $("c-to").value,
      cc: $("c-cc").value,
      bcc: $("c-bcc").value,
      subject: $("c-subject").value,
      html,
      text: $("c-body").innerText,
      attachments: [...state.composer.attachments],
      in_reply_to: state.composer.inReplyTo,
      references: state.composer.references || [],
      message_id: state.composer.draftId,
    },
  };
}

$("composer-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  if (!$("c-to").value.trim()) return ($("c-error").textContent = "Inserisci almeno un destinatario");
  const payload = { ...composerPayload(), followUpAt: state.composer.followUp };
  clearTimeout(draftTimer);
  state.composer.dirty = false;
  const snapshot = { html: $("c-body").innerHTML, composer: state.composer, fields: ["c-from", "c-to", "c-cc", "c-bcc", "c-subject"].map((id) => [id, $(id).value]), title: $("composer-title").textContent };
  $("composer").classList.add("hidden");
  hideSuggest();
  const delay = Number(S().undo_send_seconds || 0);
  let cancelled = false;
  const doSend = async () => {
    if (cancelled) return;
    try {
      await invoke("send_message", payload);
      toast(payload.followUpAt ? "Messaggio inviato · promemoria impostato" : "Messaggio inviato");
    } catch (err) {
      restore();
      $("c-error").textContent = String(err);
    }
  };
  const restore = () => {
    state.composer = snapshot.composer;
    snapshot.fields.forEach(([id, v]) => ($(id).value = v));
    $("c-body").innerHTML = snapshot.html;
    $("composer-title").textContent = snapshot.title;
    renderComposerAttachments();
    $("composer").classList.remove("hidden");
  };
  if (delay > 0) {
    toast(`Invio tra ${delay} s…`, {
      action: "Annulla",
      ms: delay * 1000,
      onAction: () => {
        cancelled = true;
        restore();
      },
    });
    setTimeout(doSend, delay * 1000);
  } else doSend();
});

$("compose-btn").onclick = () => openComposer();

// ------------------------------------------------------------------ impostazioni

const SECTIONS = [
  ["general", "⚙", "Generale"],
  ["accounts", "👤", "Account"],
  ["smart", "✨", "Smart Inbox"],
  ["notifications", "🔔", "Notifiche"],
  ["appearance", "🎨", "Aspetto"],
  ["composer", "✎", "Composer e firme"],
  ["shortcuts", "⌨", "Scorciatoie"],
  ["sync", "⟳", "Sincronizzazione"],
  ["devices", "⇄", "Dispositivi"],
  ["mcp", "⌘", "MCP"],
  ["about", "ℹ", "Informazioni"],
];
let settingsSection = "general";

function openSettings(section) {
  if (section) settingsSection = section;
  $("settings").classList.remove("hidden");
  renderSettings();
}
const closeSettings = () => {
  $("settings").classList.add("hidden");
  refreshAll();
};
$("settings-btn").onclick = () => {
  if ($("app").dataset.pane === "sidebar") setPane("list");
  openSettings();
};
listen("menu", (e) => {
  if (e.payload === "settings") $("settings").classList.contains("hidden") ? openSettings() : closeSettings();
  else if (e.payload === "compose") $("compose-btn").click();
  else if (e.payload === "sync") {
    invoke("sync_now");
    toast("Sincronizzazione avviata");
  }
});
$("settings-close").onclick = closeSettings;
$("settings").addEventListener("mousedown", (e) => e.target.id === "settings" && closeSettings());

function row(label, hint, control) {
  const r = document.createElement("div");
  r.className = "set-row";
  r.innerHTML = `<div class="txt"><div>${label}</div>${hint ? `<div class="hint">${hint}</div>` : ""}</div>`;
  r.appendChild(control);
  return r;
}
function toggle(key, after) {
  const l = document.createElement("label");
  l.className = "switch";
  l.innerHTML = `<input type="checkbox" ${S()[key] ? "checked" : ""}><span></span>`;
  l.querySelector("input").onchange = (e) => {
    S()[key] = e.target.checked;
    saveSettings();
    after && after();
  };
  return l;
}
function select(key, options, after, numeric = false) {
  const s = document.createElement("select");
  s.innerHTML = options.map(([v, l]) => `<option value="${v}">${esc(l)}</option>`).join("");
  s.value = String(S()[key]);
  s.onchange = () => {
    S()[key] = numeric ? Number(s.value) : s.value;
    saveSettings();
    after && after();
  };
  return s;
}
const h4 = (t) => Object.assign(document.createElement("h4"), { textContent: t });

async function renderSettings() {
  const nav = $("settings-nav");
  nav.innerHTML = "<h3>Impostazioni</h3>";
  for (const [id, icon, label] of SECTIONS) {
    nav.appendChild(folderEl({ icon, label, active: id === settingsSection, onClick: () => { settingsSection = id; renderSettings(); } }));
  }
  const pane = $("settings-pane");
  pane.innerHTML = `<h2>${SECTIONS.find((s) => s[0] === settingsSection)[2]}</h2>`;
  const add = (...els) => els.forEach((e) => pane.appendChild(e));

  switch (settingsSection) {
    case "general":
      add(
        row("Inbox unificata", "Mostra insieme la posta di tutti gli account.", toggle("unified_inbox", () => {
          if (!S().unified_inbox && !state.view.account) state.view = { account: state.accounts[0]?.email, folder: null, role: "inbox" };
          renderFolders();
        })),
        row("Raggruppa per conversazione", "Mostra i messaggi della stessa discussione come un'unica riga.", toggle("threads", loadThreads)),
        row("Contatori nella barra laterale", "Numero di non lette accanto alle cartelle.", select("sidebar_badges", [["inbox", "Solo Posta in arrivo"], ["all", "Tutte le cartelle"], ["none", "Nessuno"]], renderFolders)),
        row("Segna come letto all'apertura", "", toggle("mark_read_on_open")),
        row("Dopo archivia o elimina", "", select("after_action", [["next", "Apri la conversazione successiva"], ["list", "Torna alla lista"]])),
        row("Scorrimento a sinistra", "Due dita sul trackpad sopra una conversazione.", select("swipe_left", Object.entries(SWIPE).map(([k, [l]]) => [k, l || "Nessuna azione"]))),
        row("Scorrimento a destra", "", select("swipe_right", Object.entries(SWIPE).map(([k, [l]]) => [k, l || "Nessuna azione"]))),
        row("Chiedi conferma prima di eliminare", "", toggle("confirm_delete")),
        row("Carica immagini remote", "Se disattivato, le immagini esterne (spesso usate per tracciare l'apertura) si caricano solo su richiesta.", toggle("load_remote_images"))
      );
      break;

    case "accounts": {
      for (const a of state.accounts) {
        const card = document.createElement("div");
        card.className = "acct-card";
        const colorIn = document.createElement("input");
        colorIn.type = "color";
        colorIn.value = a.color || "#2563eb";
        colorIn.title = "Colore dell'account";
        const txt = document.createElement("div");
        txt.className = "txt";
        txt.innerHTML = `<div class="strong">${esc(acctLabel(a.email))}</div><div class="muted small">${a.title ? esc(a.email) + " · " : ""}${a.auth === "google" ? "Google (OAuth)" : "IMAP · " + esc(a.imap_host)}</div>`;
        const nameIn = document.createElement("input");
        nameIn.placeholder = "Nome mittente";
        nameIn.value = S().sender_names?.[a.email] || a.name || "";
        nameIn.style.width = "220px";
        const titleIn = document.createElement("input");
        titleIn.placeholder = a.email;
        titleIn.value = a.title || "";
        titleIn.style.width = "220px";
        const save = async () => {
          try {
            const cfg = await invoke("update_account", { email: a.email, name: nameIn.value.trim(), color: colorIn.value, title: titleIn.value.trim() || null });
            Object.assign(a, cfg);
            S().sender_names = { ...(S().sender_names || {}), [a.email]: nameIn.value.trim() };
            saveSettings();
            renderFolders();
          } catch (e) {
            toast(String(e), { error: true });
          }
        };
        colorIn.onchange = save;
        nameIn.onchange = save;
        titleIn.onchange = async () => {
          await save();
          renderSettings();
          loadThreads();
        };
        const rm = document.createElement("button");
        rm.className = "danger";
        rm.textContent = "Rimuovi";
        rm.onclick = async () => {
          const { primary } = await invoke("profile_status");
          const also = !primary ? "" : primary === a.email
            ? " È la casella principale: questo dispositivo smetterà di sincronizzare la configurazione, gli altri continueranno."
            : " L'account verrà rimosso anche dagli altri tuoi dispositivi.";
          if (!confirm(`Rimuovere ${a.email}? Verranno cancellati credenziali e messaggi in cache su questo dispositivo (non sul server).${also}`)) return;
          try {
            await invoke("remove_account", { email: a.email });
          } catch (e) {
            return toast(String(e), { error: true });
          }
          state.accounts = state.accounts.filter((x) => x.email !== a.email);
          if (!state.accounts.length) return location.reload();
          if (state.view.account === a.email) state.view = { account: null, folder: null, role: "inbox" };
          renderSettings();
          refreshAll();
        };
        card.append(colorIn, txt, rm);
        pane.appendChild(card);
        const sub = document.createElement("div");
        sub.className = "acct-fields";
        sub.append(
          row("Nome mittente", "Il tuo nome mostrato ai destinatari.", nameIn),
          row("Titolo account", "Solo tu lo vedrai nella barra laterale, al posto dell'indirizzo.", titleIn)
        );
        if (a.auth !== "google") {
          const pw = document.createElement("span");
          pw.className = "pw-update";
          const pwIn = document.createElement("input");
          pwIn.type = "password";
          pwIn.placeholder = "Nuova password";
          pwIn.autocomplete = "new-password";
          pwIn.spellcheck = false;
          pwIn.setAttribute("autocapitalize", "off");
          pwIn.setAttribute("autocorrect", "off");
          pwIn.style.width = "170px";
          const pwBtn = document.createElement("button");
          pwBtn.textContent = "Aggiorna";
          pwBtn.onclick = async () => {
            if (!pwIn.value) return pwIn.focus();
            pwBtn.disabled = true;
            pwBtn.textContent = "Verifica…";
            try {
              await invoke("update_password", { email: a.email, password: pwIn.value });
              pwIn.value = "";
              toast("Password verificata e salvata");
              pollStatus();
            } catch (err) {
              toast(String(err), { error: true });
            } finally {
              pwBtn.disabled = false;
              pwBtn.textContent = "Aggiorna";
            }
          };
          pwIn.onkeydown = (e) => e.key === "Enter" && pwBtn.click();
          pw.append(pwIn, pwBtn);
          sub.append(row("Password", "Se il server rifiuta l'accesso, inserisci qui una nuova password per le app: viene verificata prima di salvarla.", pw));
        }
        pane.appendChild(sub);
        if (state.accounts.length > 1) {
          const cb = document.createElement("input");
          cb.type = "checkbox";
          cb.checked = !(S().unified_hidden || []).includes(a.email);
          cb.onchange = () => {
            const hid = new Set(S().unified_hidden || []);
            cb.checked ? hid.delete(a.email) : hid.add(a.email);
            if (hid.size >= state.accounts.length) {
              cb.checked = true;
              return toast("Almeno un account deve restare nell'inbox unificata", { error: true });
            }
            S().unified_hidden = [...hid];
            saveSettings();
            renderFolders();
          };
          const lab = document.createElement("label");
          lab.className = "acct-unified muted small";
          lab.append(cb, " Mostra questo account nell'inbox unificata");
          pane.appendChild(lab);
        }
      }
      const addBtn = document.createElement("button");
      addBtn.className = "primary";
      addBtn.textContent = "+ Aggiungi account";
      addBtn.onclick = () => showSetup(true);
      add(addBtn);
      break;
    }

    case "smart":
      add(
        row("Smart Inbox", "Divide la Posta in arrivo in Persone, Notifiche e Newsletter.", toggle("smart_inbox", loadThreads)),
        row("Sezione Notifiche", "Messaggi automatici: noreply, avvisi, conferme.", toggle("smart_notifications", loadThreads)),
        row("Sezione Newsletter", "Messaggi da mailing list (con link di disiscrizione).", toggle("smart_newsletters", loadThreads)),
        row("Newsletter compresse", "La sezione Newsletter parte chiusa.", toggle("collapse_newsletters", loadThreads)),
        row("Gatekeeper", "Chi ti scrive per la prima volta aspetta la tua approvazione prima di entrare in Posta in arrivo. I mittenti che conosci già sono approvati automaticamente.", toggle("gatekeeper", loadThreads))
      );
      {
        const senders = await invoke("list_senders").catch(() => []);
        add(h4("Mittenti prioritari e bloccati"));
        if (!senders.length) pane.insertAdjacentHTML("beforeend", `<p class="muted small">Nessuno. Dal menu di una conversazione (clic destro o ⋯) puoi segnare un mittente come prioritario o bloccarlo.</p>`);
        for (const [email, status] of senders) {
          const b = document.createElement("button");
          b.textContent = "Rimuovi";
          b.onclick = async () => {
            await invoke("sender_action", { email, status: "" });
            renderSettings();
          };
          add(row(`${status === "priority" ? "★ " : "⛔ "}${esc(email)}`, status === "priority" ? "Prioritario: in cima alla lista e sempre notificato" : "Bloccato: i messaggi vanno nel Cestino", b));
        }
      }
      pane.insertAdjacentHTML("beforeend", `<p class="muted small">La classificazione usa solo le intestazioni dei messaggi, sul tuo Mac: nessun dato viene inviato a server esterni.</p>`);
      break;

    case "notifications":
      add(
        row("Notifiche per i nuovi messaggi", "Avviso di sistema quando arriva posta nella Posta in arrivo.", toggle("notifications")),
        row("Solo dalle persone", "Niente notifiche per newsletter e messaggi automatici (richiede Smart Inbox).", toggle("notify_people_only")),
        row("Numero sull'icona del Dock", "Conta i messaggi non letti in Posta in arrivo.", toggle("badge_count"))
      );
      pane.insertAdjacentHTML("beforeend", `<p class="muted small">Suoni e stile degli avvisi si regolano in Impostazioni di Sistema → Notifiche → Sail.</p>`);
      break;

    case "appearance": {
      add(
        row("Tema", "", select("theme", [["system", "Come il sistema"], ["light", "Chiaro"], ["dark", "Scuro"]], applyAppearance)),
        row("Vista elenco posta", "Classica: mittente, oggetto e anteprima su più righe. Compatta: una riga per conversazione, per vederne di più.", select("list_view", [["classic", "Classica"], ["compact", "Compatta"]], () => {
          applyAppearance();
          renderSettings();
          renderThreads();
        })),
        row("Righe di anteprima", "Testo del messaggio sotto l'oggetto, nella vista classica.", select("preview_lines", [[0, "Nascondi"], [1, "1 riga"], [2, "2 righe"], [3, "3 righe"], [4, "4 righe"]], () => {
          applyAppearance();
          renderThreads();
        }, true)),
        row("Spaziatura", "", select("density", [["comfortable", "Comoda"], ["compact", "Ridotta"]], applyAppearance)),
        row("Mostra avatar", "", select("avatars", [["everywhere", "Ovunque"], ["list", "Solo elenco posta"], ["viewer", "Solo lettura"], ["none", "Nascosti"]], () => {
          applyAppearance();
          renderThreads();
        })),
        row("Codice colore per gli account", "Nelle viste unificate l'avatar ha un anello azzurro e un pallino col colore del suo account (solo il pallino se gli avatar sono nascosti). I colori si scelgono in Account.", toggle("color_coding", () => {
          renderThreads();
          renderFolders();
        }))
      );
      const size = document.createElement("input");
      size.type = "range";
      size.min = 11;
      size.max = 17;
      size.value = S().font_size;
      size.oninput = () => {
        S().font_size = Number(size.value);
        applyAppearance();
      };
      size.onchange = saveSettings;
      add(row("Dimensione del testo", "", size));
      const sw = document.createElement("div");
      sw.className = "swatches";
      for (const c of ACCENTS) {
        const d = document.createElement("span");
        d.className = "swatch" + (S().accent === c ? " on" : "");
        d.style.background = c;
        d.onclick = () => {
          S().accent = c;
          saveSettings();
          renderSettings();
        };
        sw.appendChild(d);
      }
      add(row("Colore principale", "", sw));
      break;
    }

    case "composer": {
      add(
        row("Annulla invio", "Tempo per ripensarci dopo aver premuto Invia.", select("undo_send_seconds", [[0, "Disattivato"], [5, "5 secondi"], [10, "10 secondi"], [20, "20 secondi"], [30, "30 secondi"]], null, true)),
        row("Cita il messaggio nella risposta", "", toggle("reply_quote")),
        row("Salva le bozze automaticamente", "Nella cartella Bozze del server, qualche secondo dopo l'ultima modifica.", toggle("draft_autosave"))
      );
      add(h4("Modelli"));
      const tpls = S().templates || (S().templates = []);
      if (!tpls.length) pane.insertAdjacentHTML("beforeend", `<p class="muted small">Nel composer: Modelli… → Salva come modello, oppure creane uno qui.</p>`);
      tpls.forEach((tpl, i) => {
        const card = document.createElement("div");
        card.className = "sig-card";
        const rr = document.createElement("div");
        rr.className = "row";
        const name = document.createElement("input");
        name.value = tpl.name;
        name.placeholder = "Nome modello";
        name.onchange = () => {
          tpl.name = name.value;
          saveSettings();
        };
        const subj = document.createElement("input");
        subj.value = tpl.subject || "";
        subj.placeholder = "Oggetto (facoltativo)";
        subj.onchange = () => {
          tpl.subject = subj.value;
          saveSettings();
        };
        const del = document.createElement("button");
        del.className = "danger";
        del.textContent = "Elimina";
        del.onclick = () => {
          tpls.splice(i, 1);
          saveSettings();
          renderSettings();
        };
        rr.append(name, subj, del);
        const ed = document.createElement("div");
        ed.className = "sig-editor";
        ed.contentEditable = "true";
        ed.innerHTML = tpl.html;
        ed.onblur = () => {
          tpl.html = ed.innerHTML;
          saveSettings();
        };
        card.append(rr, ed);
        pane.appendChild(card);
      });
      const addTpl = document.createElement("button");
      addTpl.textContent = "+ Nuovo modello";
      addTpl.onclick = () => {
        tpls.push({ id: "tpl" + Date.now(), name: "Modello " + (tpls.length + 1), subject: "", html: "Ciao,<br><br>" });
        saveSettings();
        renderSettings();
      };
      add(addTpl);
      add(h4("Firme"));
      const sigs = S().signatures || (S().signatures = []);
      sigs.forEach((sig, i) => {
        const card = document.createElement("div");
        card.className = "sig-card";
        const r = document.createElement("div");
        r.className = "row";
        const name = document.createElement("input");
        name.value = sig.name;
        name.placeholder = "Nome firma";
        name.onchange = () => {
          sig.name = name.value;
          saveSettings();
        };
        const del = document.createElement("button");
        del.className = "danger";
        del.textContent = "Elimina";
        del.onclick = () => {
          sigs.splice(i, 1);
          for (const k in S().default_signature) if (S().default_signature[k] === sig.id) delete S().default_signature[k];
          saveSettings();
          renderSettings();
        };
        r.append(name, del);
        const ed = document.createElement("div");
        ed.className = "sig-editor";
        ed.contentEditable = "true";
        ed.innerHTML = sig.html;
        ed.onblur = () => {
          sig.html = ed.innerHTML;
          saveSettings();
        };
        card.append(r, ed);
        pane.appendChild(card);
      });
      const addSig = document.createElement("button");
      addSig.textContent = "+ Nuova firma";
      addSig.onclick = () => {
        const name = state.accounts[0]?.name || "Firma";
        sigs.push({ id: "sig" + Date.now(), name: "Firma " + (sigs.length + 1), html: `${esc(name)}<br>` });
        saveSettings();
        renderSettings();
      };
      add(addSig);
      if (sigs.length) {
        add(h4("Firma predefinita per account"));
        for (const a of state.accounts) {
          const s = document.createElement("select");
          s.innerHTML = `<option value="">Nessuna</option>` + sigs.map((x) => `<option value="${esc(x.id)}">${esc(x.name)}</option>`).join("");
          s.value = S().default_signature?.[a.email] || "";
          s.onchange = () => {
            S().default_signature = { ...(S().default_signature || {}), [a.email]: s.value };
            if (!s.value) delete S().default_signature[a.email];
            saveSettings();
          };
          add(row(esc(a.email), "", s));
        }
      }
      break;
    }

    case "shortcuts": {
      add(row("Scorciatoie da tastiera", "", toggle("shortcuts")));
      const keys = [
        ["C", "Scrivi un nuovo messaggio"], ["J / ↓", "Conversazione successiva"], ["K / ↑", "Conversazione precedente"],
        ["E", "Fatto (letta e archiviata)"], ["H", "Posticipa"], ["P  o  S", "Fissa / togli"], ["M", "Silenzia conversazione"], ["#  o  ⌫", "Elimina"], ["U", "Letta / non letta"],
        ["⌘ clic  /  ⇧ clic", "Selezione multipla"], ["⌘ A", "Seleziona tutte"], ["⌘ P", "Stampa"],
        ["V", "Sposta in…"], ["R", "Rispondi"], ["A", "Rispondi a tutti"], ["F", "Inoltra"], ["/", "Cerca"],
        ["⌘ ↵", "Invia (nel composer)"], ["Esc", "Chiudi finestra / composer"], ["⌘ ,", "Impostazioni"], ["⌘ R", "Sincronizza ora"],
      ];
      const t = document.createElement("table");
      t.className = "kbd-table";
      t.innerHTML = keys.map(([k, d]) => `<tr><td style="width:140px"><kbd>${k}</kbd></td><td>${d}</td></tr>`).join("");
      add(h4("Elenco"), t);
      break;
    }

    case "sync": {
      add(
        row("Controlla nuova posta ogni", "", select("sync_interval_seconds", [[30, "30 secondi"], [60, "1 minuto"], [120, "2 minuti"], [300, "5 minuti"], [900, "15 minuti"]], null, true)),
        row("Messaggi da scaricare per cartella", "Al primo collegamento, e dopo aver svuotato la cache.", select("initial_sync_count", [[100, "Ultimi 100"], [300, "Ultimi 300"], [1000, "Ultimi 1.000"], [5000, "Ultimi 5.000"]], null, true)),
        row("Sincronizza tutte le cartelle", "Altrimenti solo Posta in arrivo, Inviati, Bozze, Contrassegnati e le cartelle che apri.", toggle("sync_all_folders"))
      );
      const st = await invoke("sync_status");
      add(h4("Stato"));
      const info = document.createElement("div");
      const errs = Object.entries(st.errors);
      info.innerHTML = `
        <div class="set-row"><div class="txt">Ultima sincronizzazione</div><div class="muted">${st.last_sync ? fmtDate(st.last_sync, true) : "mai"}${st.syncing ? " · in corso" : ""}</div></div>
        ${errs.map(([a, e]) => `<div class="set-row"><div class="txt">${esc(acctLabel(a))}<div class="hint error">${esc(e.title)}${e.folder ? ` (cartella «${esc(e.folder)}»)` : ""}</div><div class="hint">${esc(e.hint)}</div><div class="hint"><code>${esc(e.detail)}</code></div></div></div>`).join("")}
        <div class="set-row"><div class="txt">Cache locale<div class="hint">${st.cached_messages} intestazioni, ${st.cached_bodies} messaggi completi</div></div><div class="muted">${fmtSize(st.cache_bytes)}</div></div>`;
      add(info);
      const b1 = document.createElement("button");
      b1.textContent = "Sincronizza ora";
      b1.onclick = () => {
        invoke("sync_now");
        toast("Sincronizzazione avviata");
      };
      const b2 = document.createElement("button");
      b2.className = "danger";
      b2.textContent = "Svuota cache";
      b2.style.marginLeft = "8px";
      b2.onclick = async () => {
        if (!confirm("Svuotare la cache? I messaggi verranno riscaricati dal server.")) return;
        await invoke("clear_cache");
        toast("Cache svuotata: nuova sincronizzazione in corso");
        renderSettings();
      };
      const wrap = document.createElement("div");
      wrap.style.marginTop = "14px";
      wrap.append(b1, b2);
      add(wrap);
      break;
    }

    case "devices":
      await renderDevices(pane, add);
      break;

    case "mcp": {
      pane.insertAdjacentHTML(
        "beforeend",
        `<p class="muted small">Il server MCP permette a un assistente AI (per esempio Claude Desktop) di cercare e leggere la tua posta dalla cache di Sail e, se lo consenti, di preparare bozze. Non può inviare messaggi: le bozze le invii tu da Sail. Ogni richiesta viene scritta nel log.</p>`
      );
      const mode = document.createElement("select");
      mode.innerHTML = `<option value="read">Sola lettura</option><option value="write">Lettura e bozze</option>`;
      mode.value = S().mcp_write ? "write" : "read";
      mode.onchange = () => {
        S().mcp_write = mode.value === "write";
        saveSettings();
      };
      add(
        row("Abilita server MCP", "Senza questa opzione il server rifiuta ogni richiesta.", toggle("mcp_enabled")),
        row("Permessi", "Con \"Lettura e bozze\" l'assistente può salvare bozze nella cartella Bozze.", mode)
      );
      if (state.accounts.length) {
        add(h4("Account visibili"));
        for (const a of state.accounts) {
          const l = document.createElement("label");
          l.className = "switch";
          const hidden = (S().mcp_excluded || []).includes(a.email);
          l.innerHTML = `<input type="checkbox" ${hidden ? "" : "checked"}><span></span>`;
          l.querySelector("input").onchange = (e) => {
            const ex = new Set(S().mcp_excluded || []);
            e.target.checked ? ex.delete(a.email) : ex.add(a.email);
            S().mcp_excluded = [...ex];
            saveSettings();
          };
          add(row(esc(a.email), "", l));
        }
      }
      const token = await invoke("mcp_token", { regenerate: false });
      const exe = (await invoke("mcp_command")) || "/Applications/Sail.app/Contents/MacOS/sail";
      S().mcp_token = token;
      add(h4("Token di accesso"));
      const tok = document.createElement("input");
      tok.readOnly = true;
      tok.value = token;
      tok.style.cssText = "width:100%;font-family:ui-monospace,Menlo,monospace;font-size:12px";
      tok.onfocus = () => tok.select();
      const copy = (text, what) =>
        navigator.clipboard.writeText(text).then(() => toast(`${what} copiato`), (e) => toast(String(e), { error: true }));
      const bCopy = document.createElement("button");
      bCopy.textContent = "Copia token";
      bCopy.onclick = () => copy(tok.value, "Token");
      const bNew = document.createElement("button");
      bNew.className = "danger";
      bNew.textContent = "Rigenera";
      bNew.style.marginLeft = "8px";
      bNew.onclick = async () => {
        if (!confirm("Generare un nuovo token? Quello attuale smette subito di funzionare e va aggiornato nel client.")) return;
        S().mcp_token = await invoke("mcp_token", { regenerate: true });
        toast("Nuovo token generato");
        renderSettings();
      };
      const tw = document.createElement("div");
      tw.style.marginTop = "8px";
      tw.append(bCopy, bNew);
      add(tok, tw);
      pane.insertAdjacentHTML(
        "beforeend",
        `<p class="muted small">Il client passa il token nella variabile d'ambiente <code>SAIL_MCP_TOKEN</code>: senza il token giusto il server rifiuta. Serve soprattutto a revocare l'accesso (Rigenera) e a evitare che un altro programma configurato per errore legga la posta. Non protegge da un programma che gira già con il tuo utente, perché potrebbe leggere anche la configurazione del client: quella protezione la danno l'interruttore qui sopra e gli account esclusi.</p>`
      );
      add(h4("Configurazione per Claude Desktop"));
      const conf = JSON.stringify({ mcpServers: { sail: { command: exe, args: ["--mcp"], env: { SAIL_MCP_TOKEN: token } } } }, null, 2);
      const pre = document.createElement("pre");
      pre.textContent = conf;
      pre.style.cssText = "font-size:11px;padding:10px;border-radius:6px;background:rgba(127,127,127,.12);overflow:auto;user-select:text";
      const bConf = document.createElement("button");
      bConf.textContent = "Copia configurazione";
      bConf.onclick = () => copy(conf, "Configurazione");
      add(pre, bConf);
      pane.insertAdjacentHTML(
        "beforeend",
        `<p class="muted small">In Claude Desktop: Impostazioni → Sviluppatore → Modifica configurazione, incolla la voce <code>sail</code> dentro <code>mcpServers</code> e riavvia Claude.</p>`
      );
      break;
    }

    case "about":
      pane.insertAdjacentHTML(
        "beforeend",
        `<p><b>Sail</b> ${esc(state.version)}</p>
         <p class="muted">Client di posta in Rust + Tauri 2. Usa solo protocolli standard (IMAP, SMTP, OAuth 2.0): nessun server di terze parti tra te e la tua posta.</p>
         <p class="muted small">Credenziali nel Portachiavi di macOS · cache in ~/Library/Application Support/dev.andrea.sail</p>
         <p class="muted small">Log diagnostico (connessioni ed errori, mai password): <span id="log-path"></span></p>
         <p><button id="show-log">Mostra il log nel Finder</button></p>
         <p><button id="check-update">Cerca aggiornamenti</button> <span id="update-status" class="muted small"></span></p>`
      );
      $("check-update").onclick = () => checkForUpdate(true);
      invoke("log_path").then((p) => {
        $("log-path").textContent = p || "non disponibile";
        $("show-log").onclick = () => p && window.__TAURI__.opener.revealItemInDir(p).catch((e) => toast(String(e), { error: true }));
      });
      break;
  }
}

// ------------------------------------------------------------------ scorciatoie da tastiera

document.addEventListener("keydown", (e) => {
  const open = (id) => !$(id).classList.contains("hidden");
  if (e.metaKey && e.key === ",") {
    e.preventDefault();
    return open("settings") ? closeSettings() : openSettings();
  }
  if (e.metaKey && e.key.toLowerCase() === "r") {
    e.preventDefault();
    invoke("sync_now");
    return toast("Sincronizzazione avviata");
  }
  if (open("composer")) {
    if (e.key === "Escape") closeComposer();
    if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) $("composer-form").requestSubmit();
    return;
  }
  if (e.key === "Escape") {
    if (open("move-dialog")) return $("move-dialog").classList.add("hidden");
    if (open("sidebar-picker")) return $("sidebar-picker").classList.add("hidden");
    if (open("ctx-menu")) return $("ctx-menu").classList.add("hidden");
    if (open("sync-panel")) return hideSyncPanel();
    if (open("settings")) return closeSettings();
    if (open("setup") && state.accounts.length) return $("setup").classList.add("hidden");
  }
  if (open("settings") || open("setup") || open("move-dialog") || open("sidebar-picker")) return;
  if (["INPUT", "TEXTAREA", "SELECT"].includes(document.activeElement?.tagName)) {
    if (e.key === "Escape") document.activeElement.blur();
    return;
  }
  if (S().shortcuts && e.metaKey && e.key.toLowerCase() === "a") {
    e.preventDefault();
    state.multi = new Set(state.threads.filter((t) => !t.pending).map(tkey));
    state.selected = null;
    renderThreads();
    return renderBulk();
  }
  if (e.metaKey && e.key.toLowerCase() === "p" && state.selected) {
    e.preventDefault();
    return printThread();
  }
  if (!S().shortcuts || e.metaKey || e.ctrlKey) return;
  const sel = state.selected;
  const idx = sel ? state.threads.findIndex((t) => t.account === sel.account && t.thread_id === sel.thread_id) : -1;
  const map = {
    c: () => openComposer(), n: () => openComposer(),
    j: () => state.threads[idx + 1] && openThread(state.threads[idx + 1]),
    ArrowDown: () => state.threads[idx + 1] && openThread(state.threads[idx + 1]),
    k: () => idx > 0 && openThread(state.threads[idx - 1]),
    ArrowUp: () => idx > 0 && openThread(state.threads[idx - 1]),
    e: () => act("done"), "#": () => act("trash"), Backspace: () => act("trash"),
    s: () => act("flag"), p: () => act("flag"), u: () => act("unread"), v: () => act("move"),
    h: () => act("snooze"), m: () => muteSelected(),
    r: () => act("reply"), a: () => act("replyall"), f: () => act("forward"),
    "/": () => openSearch(),
  };
  const fn = map[e.key];
  if (fn) {
    e.preventDefault();
    fn();
  }
});

async function muteSelected() {
  const sel = state.selected;
  if (!sel) return;
  const t = state.threads.find((x) => x.account === sel.account && x.thread_id === sel.thread_id);
  const action = t?.muted ? "unmute" : "mute";
  await runAction(sel, action).catch((e) => toast(String(e), { error: true }));
  if (t) t.muted = !t.muted;
  toast(action === "mute" ? "Conversazione silenziata" : "Notifiche riattivate");
  renderThreads();
}

// Clic su una notifica (o "Rispondi"): apre la conversazione.
listen("open-thread", async (e) => {
  const { account, folder, thread_id, reply } = e.payload;
  if (!thread_id) return;
  const t = state.threads.find((x) => x.account === account && x.thread_id === thread_id) || { account, folder, thread_id, subject: "", unread: false, flagged: false };
  await openThread(t);
  if (reply) act("reply");
});

boot();
paintIcons();
