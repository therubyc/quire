"use strict";
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (s) => document.querySelector(s);
const el = (tag, props = {}, ...kids) => {
  const n = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (k === "class") n.className = v;
    else if (k === "text") n.textContent = v;
    else if (k.startsWith("on")) n.addEventListener(k.slice(2), v);
    else n.setAttribute(k, v);
  }
  kids.flat().forEach((c) => c != null && n.append(c));
  return n;
};

const STATUS = {
  stapel: { label: "Lesestapel", dot: "#2E4A3F" },
  getaggt: { label: "Getaggt", dot: "#4F6D9A" },
  ungetaggt: { label: "Nicht getaggt", dot: "#8A6BA8" },
  zu_pruefen: { label: "Zu prüfen", dot: "#B07A22" },
  ignorieren: { label: "Ignoriert", dot: "#9A948A" },
};

function loadSettings() {
  const base = { font: "Newsreader", size: 19, width: 680, theme: "paper", images: true, adblock: true, v: 2 };
  let stored = {};
  try { stored = JSON.parse(localStorage.getItem("quire.settings") || "{}"); } catch { /* leer */ }
  // Ältere Versionen haben „Bilder aus“ mitgespeichert, ohne dass es eine Entscheidung war.
  if (stored.v !== 2) { stored.images = true; stored.v = 2; }
  return Object.assign(base, stored);
}

const state = {
  status: null,       // Antwort von status()
  view: "stapel",     // stapel | zu_pruefen | ignorieren
  tag: null,
  list: [],
  current: null,      // geöffnete Mail { message, highlights }
  rawHtml: "",
  senderTab: "zu_pruefen",
  selecting: false,
  selected: new Set(), // Mail-IDs im Auswahlmodus
  settings: loadSettings(),
};

// --- kleine Helfer ------------------------------------------------------------------

function toast(msg, ms = 3500) {
  const t = $("#toast");
  t.textContent = msg;
  t.hidden = false;
  clearTimeout(toast.t);
  toast.t = setTimeout(() => (t.hidden = true), ms);
}

async function call(cmd, args) {
  try {
    return await invoke(cmd, args);
  } catch (e) {
    toast(String(e), 6000);
    throw e;
  }
}

// Einfacher Dialog: gibt den `value` des gewählten Knopfs zurück (Esc / Klick daneben: null).
function modal(title, body, buttons) {
  return new Promise((resolve) => {
    const box = $("#modal");
    const done = (v) => { box.hidden = true; document.removeEventListener("keydown", onKey, true); resolve(v); };
    const onKey = (e) => { if (e.key === "Escape") { e.stopPropagation(); done(null); } };
    $("#m-title").textContent = title;
    $("#m-body").replaceChildren(...[].concat(body).filter(Boolean));
    $("#m-btns").replaceChildren(...buttons.map((b) => el("button", { class: b.primary ? "primary" : b.danger ? "danger" : "", text: b.label, onclick: () => done(b.value === undefined ? b.label : (typeof b.value === "function" ? b.value() : b.value)) })));
    box.onmousedown = (e) => { if (e.target === box) done(null); };
    document.addEventListener("keydown", onKey, true);
    box.hidden = false;
    $("#m-btns button.primary, #m-btns button")?.focus();
  });
}

// HTML-Zeichen wie &#39; in Vorschautexten (Gmail liefert sie so) in normalen Text verwandeln.
function decodeEntities(s) {
  if (!s || !s.includes("&")) return s || "";
  const t = document.createElement("textarea");
  t.innerHTML = s;
  return t.value;
}

function fmtDate(sec) {
  if (!sec) return "";
  const d = new Date(sec * 1000), now = new Date();
  if (d.toDateString() === now.toDateString()) return d.toLocaleTimeString("de-DE", { hour: "2-digit", minute: "2-digit" });
  const days = (now - d) / 864e5;
  if (days < 6) return d.toLocaleDateString("de-DE", { weekday: "short" });
  return d.toLocaleDateString("de-DE", { day: "numeric", month: "short" });
}

function showScreen(name) {
  for (const id of ["setup", "login", "app"]) $("#" + id).hidden = id !== name;
}

// --- Einstellungen der Leseansicht ---------------------------------------------------------

function applySettings() {
  const s = state.settings;
  const root = document.documentElement.style;
  root.setProperty("--read-font", `"${s.font}"`);
  root.setProperty("--read-size", s.size + "px");
  root.setProperty("--read-width", s.width + "px");
  document.body.dataset.theme = s.theme;
  $("#font").value = s.font;
  $("#size").value = s.size;
  $("#width").value = s.width;
  $("#theme").value = s.theme;
  $("#images").checked = s.images;
  $("#adblock").checked = s.adblock;
}

function bindSettings() {
  const save = () => localStorage.setItem("quire.settings", JSON.stringify(state.settings));
  $("#font").onchange = (e) => { state.settings.font = e.target.value; applySettings(); save(); };
  $("#size").oninput = (e) => { state.settings.size = +e.target.value; applySettings(); save(); };
  $("#width").oninput = (e) => { state.settings.width = +e.target.value; applySettings(); save(); };
  $("#theme").onchange = (e) => { state.settings.theme = e.target.value; applySettings(); save(); };
  $("#images").onchange = (e) => { state.settings.images = e.target.checked; save(); renderBody(); };
  $("#adblock").onchange = (e) => { state.settings.adblock = e.target.checked; save(); renderBody(); };
}

// --- Start / Anmeldung -----------------------------------------------------------------------

async function boot() {
  applySettings();
  bindSettings();
  const st = await call("status");
  state.status = st;
  if (!st.hasCredentials) return showScreen("setup");
  if (!st.signedIn) return showScreen("login");
  enterApp();
}

async function enterApp() {
  showScreen("app");
  await refreshStatus();
  await loadList();
  if (!state.status.lastSync) doSync();
}

async function refreshStatus() {
  state.status = await call("status");
  renderSide();
}

$("#save-creds").onclick = async () => {
  $("#setup-err").textContent = "";
  try {
    await invoke("save_credentials", { clientId: $("#cid").value, clientSecret: $("#csec").value });
    boot();
  } catch (e) {
    $("#setup-err").textContent = String(e);
  }
};
$("#change-creds").onclick = () => showScreen("setup");
$("#sign-in").onclick = async () => {
  $("#sign-in").disabled = true;
  $("#login-msg").textContent = "Der Browser öffnet sich. Bitte dort anmelden und zustimmen …";
  try {
    await invoke("sign_in");
    $("#login-msg").textContent = "";
    enterApp();
  } catch (e) {
    $("#login-msg").textContent = String(e);
  } finally {
    $("#sign-in").disabled = false;
  }
};
$("#sign-out").onclick = async () => {
  await call("sign_out");
  showScreen("login");
};
document.addEventListener("click", (e) => {
  const a = e.target.closest("a[data-ext]");
  if (a) {
    e.preventDefault();
    invoke("open_external", { url: a.href });
  }
});

// --- Abgleich --------------------------------------------------------------------------------

listen("sync-progress", (e) => {
  const { phase, done, total } = e.payload;
  $("#sync-info").textContent = total ? `${phase} (${done}/${total})` : phase;
});

async function doSync(force = false) {
  const btn = $("#sync");
  btn.disabled = true;
  $("#resort").disabled = true;
  btn.textContent = force ? "Ordnet neu ein …" : "Gleicht ab …";
  try {
    const r = await invoke("sync_now", { days: 30, force });
    $("#sync-info").textContent = r.neue_mails
      ? `${r.neue_mails} Mails: ${r.stapel} im Stapel, ${r.zu_pruefen} zu prüfen, ${r.ignoriert} ignoriert`
      : "Alles aktuell.";
  } catch (e) {
    $("#sync-info").textContent = "";
    toast(String(e), 7000);
  } finally {
    btn.disabled = false;
    $("#resort").disabled = false;
    btn.textContent = "Jetzt abgleichen";
    await refreshStatus();
    if (!$("#panel").hidden) return renderSendersPanel();
    await loadList();
  }
}
$("#sync").onclick = () => doSync(false);
$("#resort").onclick = () => doSync(true);
$("#export").onclick = async () => {
  try {
    const path = await invoke("export_data");
    toast("Gespeichert: " + path, 8000);
  } catch (e) {
    toast(String(e), 7000);
  }
};

// --- Seitenleiste & Liste --------------------------------------------------------------------

function renderSide() {
  const counts = Object.fromEntries((state.status.counts || []).map((c) => [c.status, c]));
  counts.getaggt = state.status.tagged;
  counts.ungetaggt = state.status.untagged;
  const panelOpen = !$("#panel").hidden;
  $("#nav").replaceChildren(
    ...Object.entries(STATUS).map(([key, meta]) => {
      const c = counts[key];
      const n = key === "stapel" ? c?.unread ?? 0 : c?.total ?? 0;
      return el("button", {
        class: "navitem" + (state.view === key && !state.tag && !panelOpen ? " active" : ""),
        onclick: () => { state.view = key; state.tag = null; closePanel(); loadList(); renderSide(); },
      }, el("span", { class: "dot", style: `background:${meta.dot}` }), el("span", { class: "lbl", text: meta.label }), el("span", { class: "n", text: n || "" }));
    })
  );
  $("#tag-nav").replaceChildren(
    ...(state.status.tags || []).map((t) =>
      dropTarget(el("button", {
        class: "navitem" + (state.tag === t.tag && !panelOpen ? " active" : ""),
        onclick: () => { state.view = "stapel"; state.tag = t.tag; closePanel(); loadList(); renderSide(); },
      }, el("span", { class: "dot" }), el("span", { class: "lbl", text: t.tag }), el("span", { class: "n", text: t.count })), (row) => assignTag(row, t.tag))
    ),
    dropTarget(el("button", { class: "navitem newtag", title: "Mail hierher ziehen, um einen neuen Tag anzulegen" }, el("span", { class: "lbl", text: "+ Neuer Tag (Mail hierher ziehen)" })),
      async (row) => {
        const input = el("input", { placeholder: "Name des Tags", spellcheck: "false" });
        input.addEventListener("keydown", (e) => { if (e.key === "Enter") $("#m-btns button.primary")?.click(); });
        setTimeout(() => input.focus(), 0);
        const ok = await modal("Neuer Tag", input, [{ label: "Abbrechen", value: null }, { label: "Anlegen", primary: true, value: () => input.value.trim() }]);
        if (ok) assignTag(row, ok);
      })
  );
  const ls = state.status.lastSync;
  if (ls && !$("#sync-info").textContent) {
    $("#sync-info").textContent = "Zuletzt: " + new Date(+ls * 1000).toLocaleString("de-DE", { dateStyle: "short", timeStyle: "short" });
  }
}

async function loadList() {
  state.list = await call("list_messages", { status: state.view, tag: state.tag });
  $("#list-title").textContent = state.tag ? `# ${state.tag}` : STATUS[state.view].label;
  state.selected = new Set([...state.selected].filter((id) => state.list.some((m) => m.id === id)));
  renderList();
}

function renderList() {
  const q = $("#search").value.trim().toLowerCase();
  const rows = state.list
    .map((m) => ({ ...m, snippet: decodeEntities(m.snippet), subject: decodeEntities(m.subject) }))
    .filter((m) => !q || (m.subject + m.name + m.snippet).toLowerCase().includes(q));
  const box = $("#list");
  if (!rows.length) {
    const none = { zu_pruefen: "Nichts zu prüfen.", getaggt: "Noch keine Mail mit Tag. Ziehe eine Mail auf einen Tag links.", ungetaggt: "Alles hat einen Tag." }[state.view];
    box.replaceChildren(el("p", { class: "empty", text: q ? "Keine Treffer." : none || "Noch nichts da. Klicke links auf „Jetzt abgleichen“." }));
    renderSelBar();
    return;
  }
  const unsubbed = new Set(state.status.unsubscribed || []);
  $("#list-col").classList.toggle("selecting", state.selecting);
  box.replaceChildren(
    ...rows.map((m) =>
      el("button", {
        class: "item" + (m.read ? "" : " unread") + (state.current?.message.row.id === m.id ? " active" : "") + (state.selected.has(m.id) ? " sel" : ""),
        "data-id": m.id,
        draggable: "true",
        onclick: () => (state.selecting ? toggleSelect(m.id) : openMessage(m.id)),
        ondragstart: (e) => {
          e.dataTransfer.setData("text/plain", m.id);
          e.dataTransfer.effectAllowed = "copy";
          state.drag = m;
          document.body.classList.add("dragging");
        },
        ondragend: () => { state.drag = null; document.body.classList.remove("dragging"); },
      },
        state.selecting ? el("input", { type: "checkbox", class: "chk", tabindex: "-1", ...(state.selected.has(m.id) ? { checked: "" } : {}) }) : null,
        el("div", { class: "from" }, el("span", { text: m.name || m.addr }), el("span", { text: fmtDate(m.received) })),
        el("div", { class: "subj", text: m.subject || "(ohne Betreff)" }),
        el("div", { class: "snip", text: m.snippet }),
        m.tags.length || unsubbed.has(m.addr) ? el("div", { class: "tags" }, m.tags.map((t) => el("span", { class: "tag", text: t })), unsubbed.has(m.addr) ? el("span", { class: "chip unsub", text: "abbestellt" }) : null) : null
      )
    )
  );
  renderSelBar();
}

// --- Ziehen auf Tags ---------------------------------------------------------------------------

function dropTarget(node, onDrop) {
  node.addEventListener("dragover", (e) => { if (state.drag) { e.preventDefault(); e.dataTransfer.dropEffect = "copy"; node.classList.add("drop"); } });
  node.addEventListener("dragleave", () => node.classList.remove("drop"));
  node.addEventListener("drop", (e) => {
    e.preventDefault();
    node.classList.remove("drop");
    const row = state.drag;
    state.drag = null;
    if (row) onDrop(row);
  });
  return node;
}

// Tag setzen; wenn der Absender weitere Mails (oder noch keinen Standard-Tag) hat, wird gefragt.
async function assignTag(row, rawTag, { silent = false } = {}) {
  const tag = rawTag.trim();
  if (!tag) return;
  if (row.tags.includes(tag) && silent) return;
  const info = await call("sender_tag_info", { addr: row.addr, tag });
  let all = false;
  if (!info.rule) {
    const who = row.name || row.addr;
    const others = info.without - (row.tags.includes(tag) ? 0 : 1);
    const choice = await modal(`„${tag}“ für alle Mails von ${who}?`,
      el("p", { class: "muted", text: others > 0
        ? `${who} hat ${info.total} Mails bei Quire (${others} weitere ohne diesen Tag). Soll ${others === 1 ? "sie" : "sie alle"} und jede künftige Ausgabe ebenfalls „${tag}“ bekommen?`
        : `Soll auch jede künftige Ausgabe von ${who} automatisch „${tag}“ bekommen?` }),
      [{ label: "Abbrechen", value: null }, { label: "Nur diese Mail", value: "one" }, { label: `Alle von ${who}`, value: "all", primary: true }]);
    if (!choice) return;
    all = choice === "all";
  }
  await call("add_tag", { id: row.id, tag, wholeSender: all ? row.addr : null });
  toast(all ? `„${tag}“ gilt jetzt für alle Mails von ${row.name || row.addr}.` : `„${tag}“ gesetzt.`);
  if (state.current?.message.row.id === row.id && !state.current.message.row.tags.includes(tag)) state.current.message.row.tags.push(tag);
  await refreshStatus();
  await loadList();
  if (state.current) renderTags();
}

// --- Absender-Leiste rechts: alle Ausgaben dieses Absenders ------------------------------------

function showSenderBar(on) {
  $("#sender-col").hidden = !on;
  $("#app").classList.toggle("has-sender", on);
}

function cadence(dates) {
  if (dates.length < 2) return "bisher nur eine Ausgabe";
  const gaps = dates.slice(1).map((d, i) => (dates[i] - d) / 86400).sort((a, b) => a - b);
  const med = gaps[Math.floor(gaps.length / 2)];
  if (med < 1.5) return "täglich";
  if (med < 4) return `alle ${Math.round(med)} Tage`;
  if (med < 10) return "wöchentlich";
  if (med < 20) return "alle zwei Wochen";
  if (med < 45) return "monatlich";
  return `alle ${Math.round(med / 30)} Monate`;
}

async function renderSenderBar() {
  const m = state.current?.message.row;
  if (!m) return showSenderBar(false);
  const rows = await call("sender_messages", { addr: m.addr });
  if (state.current?.message.row.id !== m.id) return;
  showSenderBar(true);
  const dates = rows.map((r) => r.received).filter(Boolean);
  const first = dates.length ? new Date(Math.min(...dates) * 1000) : null;
  const unsubbed = (state.status.unsubscribed || []).includes(m.addr);
  const unread = rows.filter((r) => !r.read && r.status === "stapel").length;
  const fmt = (d) => d.toLocaleDateString("de-DE", { day: "numeric", month: "short", year: "2-digit" });
  $("#sender-col").replaceChildren(
    el("h3", { text: m.name || m.addr }),
    el("div", { class: "facts" },
      el("div", {}, el("b", { text: `${rows.length} Ausgabe${rows.length === 1 ? "" : "n"}` }), first ? ` seit ${fmt(first)}` : ""),
      el("div", {}, "Rhythmus: ", el("b", { text: cadence(dates) })),
      unread ? el("div", { text: `${unread} ungelesen` }) : null,
      unsubbed ? el("div", { text: "Abbestellt" }) : null,
      el("div", { text: m.addr })),
    unsubbed ? null : el("button", { class: "unsubbtn", text: "Newsletter abbestellen", onclick: () => unsubscribeFlow(new Map([[m.addr, m.name || m.addr]])) }),
    ...rows.map((r) =>
      el("button", { class: "sm" + (r.id === m.id ? " cur" : "") + (r.status !== "stapel" ? " other" : ""), onclick: () => openMessage(r.id) },
        decodeEntities(r.subject) || "(ohne Betreff)",
        el("small", { text: new Date(r.received * 1000).toLocaleDateString("de-DE", { day: "numeric", month: "short", year: "numeric" }) + (r.read ? "" : " · ungelesen") })))
  );
}

// --- Auswahl & Abbestellen ---------------------------------------------------------------------

function toggleSelect(id) {
  state.selected.has(id) ? state.selected.delete(id) : state.selected.add(id);
  renderList();
}
function renderSelBar() {
  $("#selbar").hidden = !state.selecting;
  $("#select-toggle").classList.toggle("on", state.selecting);
  const addrs = new Set(state.list.filter((m) => state.selected.has(m.id)).map((m) => m.addr));
  $("#sel-count").textContent = state.selected.size ? `${state.selected.size} Mails von ${addrs.size} Absendern` : "Mails markieren";
  $("#sel-unsub").disabled = !state.selected.size;
}
$("#select-toggle").onclick = () => {
  state.selecting = !state.selecting;
  if (!state.selecting) state.selected.clear();
  renderList();
};
$("#sel-done").onclick = () => { state.selecting = false; state.selected.clear(); renderList(); };
$("#sel-all").onclick = () => {
  const visible = [...document.querySelectorAll("#list .item")].map((i) => i.dataset.id);
  const allOn = visible.every((id) => state.selected.has(id));
  visible.forEach((id) => (allOn ? state.selected.delete(id) : state.selected.add(id)));
  renderList();
};
$("#sel-unsub").onclick = async () => {
  const bySender = new Map();
  state.list.filter((m) => state.selected.has(m.id)).forEach((m) => bySender.set(m.addr, m.name || m.addr));
  await unsubscribeFlow(bySender);
};

async function unsubscribeFlow(bySender) {
  const ok = await modal(`${bySender.size} Newsletter abbestellen?`, [
    el("p", { class: "muted", text: "Quire meldet diese Absender über den Abmelde-Link in ihren Mails ab. Das lässt sich nicht rückgängig machen." }),
    el("ul", {}, [...bySender].map(([addr, name]) => el("li", { text: `${name} (${addr})` }))),
  ], [{ label: "Abbrechen", value: false }, { label: "Jetzt abbestellen", danger: true, value: true }]);
  if (!ok) return;
  toast("Bestellt ab …", 20000);
  const results = await call("unsubscribe_senders", { addrs: [...bySender.keys()] });
  $("#toast").hidden = true;
  await showUnsubResults(results, bySender);
  state.selecting = false;
  state.selected.clear();
  await refreshStatus();
  await loadList();
  if (state.current) renderSenderBar();
}

async function showUnsubResults(results, names) {
  const nm = (a) => names.get(a) || a;
  const done = results.filter((r) => r.result === "done");
  const manual = results.filter((r) => r.result === "browser" || r.result === "mailto");
  const failed = results.filter((r) => !["done", "browser", "mailto"].includes(r.result));
  const why = { none: "die Mails enthalten keinen Abmelde-Link", error: "Anfrage fehlgeschlagen" };
  const body = [
    done.length ? el("p", { text: `✓ Automatisch abbestellt: ${done.map((r) => nm(r.addr)).join(", ")}` }) : null,
    manual.length ? el("p", { class: "muted", text: "Diese Absender wollen eine Bestätigung von dir. Öffnen, dort abschicken, dann „Erledigt“:" }) : null,
    ...manual.map((r) => {
      const row = el("div", { class: "res" }, el("span", { text: `${nm(r.addr)} · ${r.result === "mailto" ? "per E-Mail" : "im Browser"}` }));
      row.append(
        el("button", { text: "Öffnen", onclick: () => invoke("open_external", { url: r.url }).catch((e) => toast(String(e))) }),
        el("button", { text: "Erledigt", onclick: async (e) => { await call("confirm_unsubscribed", { addr: r.addr }); e.target.textContent = "✓"; e.target.disabled = true; } })
      );
      return row;
    }),
    failed.length ? el("p", { class: "muted", text: "Nicht möglich: " + failed.map((r) => `${nm(r.addr)} – ${why[r.result] || r.result}`).join("; ") }) : null,
  ];
  await modal("Abbestellen", body, [{ label: "Schließen", primary: true, value: true }]);
}
$("#search").oninput = renderList;

document.addEventListener("keydown", (e) => {
  if (["INPUT", "SELECT", "TEXTAREA"].includes(document.activeElement?.tagName)) return;
  if (e.key !== "j" && e.key !== "k") return;
  const items = [...document.querySelectorAll("#list .item")];
  const cur = items.findIndex((i) => i.classList.contains("active"));
  const next = items[Math.min(items.length - 1, Math.max(0, cur + (e.key === "j" ? 1 : -1)))];
  next?.click();
  next?.scrollIntoView({ block: "nearest" });
});

// --- Lesen -------------------------------------------------------------------------------------

async function openMessage(id) {
  closePanel();
  $("#empty").hidden = true;
  const res = await call("open_message", { id });
  state.current = res;
  const m = res.message.row;
  $("#article").hidden = false;
  $("#a-from").textContent = m.name || m.addr;
  $("#a-title").textContent = decodeEntities(m.subject) || "(ohne Betreff)";
  const mins = m.words ? Math.max(1, Math.round(m.words / 230)) : 0;
  $("#a-meta").textContent = [m.addr, new Date(m.received * 1000).toLocaleDateString("de-DE", { dateStyle: "long" }), mins ? `${mins} Min. Lesezeit` : ""].filter(Boolean).join(" · ");
  $("#decide").hidden = m.status !== "zu_pruefen";
  renderFix();
  $("#reader-scroll").scrollTop = 0;
  state.rawHtml = res.message.html;
  renderBody();
  renderTags();
  renderSenderBar();
  const row = state.list.find((x) => x.id === id);
  if (row) row.read = true;
  document.querySelectorAll("#list .item").forEach((i) => {
    i.classList.toggle("active", i.dataset.id === id);
    if (i.dataset.id === id) i.classList.remove("unread");
  });
  refreshStatus();
}

// Mit einem Klick korrigieren, wenn die Erkennung danebenliegt. Die Entscheidung gilt für den
// Absender und fließt in die Auswertung ein.
function renderFix() {
  const m = state.current.message.row;
  const box = $("#fix");
  if (m.status === "zu_pruefen") { box.hidden = true; return; }
  const toIgnore = m.status === "stapel";
  box.hidden = false;
  $("#fix-text").textContent = toIgnore ? "Falsch einsortiert?" : "Gehört doch in den Stapel?";
  $("#fix-btn").textContent = toIgnore ? "Kein Newsletter" : "Doch Newsletter";
  $("#fix-btn").onclick = async () => {
    await call("decide_sender", { addr: m.addr, isNewsletter: !toIgnore });
    toast(toIgnore ? `${m.name || m.addr} wird künftig ignoriert.` : `${m.name || m.addr} landet künftig im Stapel.`);
    state.current = null;
    $("#article").hidden = true;
    showSenderBar(false);
    $("#empty").hidden = false;
    await refreshStatus();
    await loadList();
  };
}

// Werbeblocker: bekannte Werbe-/Tracking-Domains, Anzeigen-Beschriftungen und typische Banner-Formate.
const AD_HOSTS = /(^|\.)(doubleclick\.net|googlesyndication\.com|googleadservices\.com|adservice\.google\.[a-z.]+|g\.doubleclick\.net|criteo\.(com|net)|taboola\.com|outbrain\.com|adform\.net|adnxs\.com|smartadserver\.com|rubiconproject\.com|pubmatic\.com|openx\.net|amazon-adsystem\.com|adition\.com|advertising\.com|yieldlab\.net|teads\.tv|zemanta\.com|revcontent\.com|mgid\.com|ligatus\.com|sovrn\.com|adsrvr\.org|bidswitch\.net|casalemedia\.com|moatads\.com|2mdn\.net|serving-sys\.com|adroll\.com|quantserve\.com|scorecardresearch\.com)$/i;
const AD_PATH = /\/(ads?|adserver|adserv|banner|banners|sponsor|sponsored|advert|advertisement)[\/._?-]|[?&](utm_medium=(cpc|paid|display|banner)|adid=|ad_id=)/i;
const AD_LABEL = /^(anzeige|werbung|advertisement|advertorial|sponsored|sponsored content|promoted|bezahlte partnerschaft|in zusammenarbeit mit|ad|ads|anzeige\s*·.*)$/i;
const AD_SIZES = [[300, 250], [728, 90], [320, 50], [300, 600], [970, 250], [160, 600], [468, 60], [336, 280], [320, 100], [970, 90]];

function hostOf(url) { try { return new URL(url, "https://x.invalid").hostname; } catch { return ""; } }

function blockAds(root) {
  let n = 0;
  const total = root.textContent.length;
  const drop = (node) => { if (node?.isConnected) { node.remove(); n++; } };
  // 1) Links und Bilder bekannter Werbedienste (auch Banner, die als Link um ein Bild liegen)
  root.querySelectorAll("a[href]").forEach((a) => {
    const href = a.getAttribute("href") || "";
    if (AD_HOSTS.test(hostOf(href)) || (a.querySelector("img") && !a.textContent.trim() && AD_PATH.test(href))) drop(a);
  });
  root.querySelectorAll("img").forEach((img) => {
    const src = img.getAttribute("src") || "";
    const w = parseInt(img.getAttribute("width") || "", 10), h = parseInt(img.getAttribute("height") || "", 10);
    const bannerSize = AD_SIZES.some(([bw, bh]) => w === bw && h === bh);
    if (AD_HOSTS.test(hostOf(src)) || AD_PATH.test(src) || (bannerSize && img.closest("a") && !img.closest("a").textContent.trim())) drop(img.closest("a") || img);
  });
  root.querySelectorAll("iframe, ins, script, object, embed").forEach(drop);
  // 2) Anzeigen-Blöcke: eine kurze Zeile „Anzeige“ / „Werbung“ markiert den Block darum
  root.querySelectorAll("p, span, div, td, th, h6, small, em, strong, font, center").forEach((lab) => {
    if (!lab.isConnected || lab.children.length > 1) return;
    const t = lab.textContent.trim();
    if (t.length > 40 || !AD_LABEL.test(t.replace(/[:.\s]+$/g, ""))) return;
    const block = lab.closest("table, section, article, div") ;
    if (block && block.textContent.trim().length < Math.min(600, total * 0.3) && block.querySelector("a, img") && !block.querySelector("h1, h2")) drop(block);
    else drop(lab);
  });
  return n;
}

const TRACKER_URL = /\/(open|track|tracking|pixel|beacon|wf\/open)[\/.?]|[?&](open|track)=|\bpixel\b/i;

function renderBody() {
  if (!state.current) return;
  const body = $("#body");
  if (!state.rawHtml) {
    body.replaceChildren(el("p", { class: "muted", text: "Der Text konnte nicht geladen werden. Bitte abgleichen und erneut öffnen." }));
    return;
  }
  // Parsen in ein inaktives <template>: Bilder werden dabei noch nicht geladen
  const tpl = document.createElement("template");
  tpl.innerHTML = state.rawHtml; // bereits im Rust-Kern bereinigt (ammonia)
  tpl.content.querySelectorAll("img").forEach((img) => {
    const w = parseInt(img.getAttribute("width") || "", 10);
    const h = parseInt(img.getAttribute("height") || "", 10);
    const tiny = (w > 0 && w <= 3) || (h > 0 && h <= 3);
    const tracker = tiny || ((!w || w <= 3) && TRACKER_URL.test(img.getAttribute("src") || ""));
    if (tracker) { img.remove(); return; }           // Tracking-Pixel gibt es nie
    if (!state.settings.images) {
      const alt = img.getAttribute("alt");
      img.replaceWith(alt ? el("span", { class: "muted small", text: `[Bild: ${alt}] ` }) : document.createTextNode(""));
    } else {
      img.setAttribute("referrerpolicy", "no-referrer"); // manche Server sperren fremde Herkunft
      img.setAttribute("loading", "lazy");
    }
  });
  const blocked = state.settings.adblock ? blockAds(tpl.content) : 0;
  $("#adcount").textContent = blocked ? `(${blocked} entfernt)` : "";
  tpl.content.querySelectorAll("a").forEach((a) => a.setAttribute("data-link", a.getAttribute("href") || ""));
  body.replaceChildren(tpl.content);
  applyHighlights();
}

$("#body").addEventListener("click", (e) => {
  const a = e.target.closest("a");
  if (a) {
    e.preventDefault();
    const href = a.getAttribute("data-link");
    if (href) invoke("open_external", { url: href }).catch((err) => toast(String(err)));
    return;
  }
  const mark = e.target.closest("mark[data-hid]");
  if (mark) showPalette(mark.getBoundingClientRect(), mark.dataset.hid);
});

// Tags
function renderTags() {
  const m = state.current.message.row;
  const box = $("#a-tags");
  box.replaceChildren(
    ...m.tags.map((t) => el("button", { class: "tag rm", title: "Tag entfernen", text: t + " ×", onclick: async () => {
      await call("remove_tag", { id: m.id, tag: t });
      m.tags = m.tags.filter((x) => x !== t);
      renderTags(); refreshStatus(); loadList();
    } })),
    el("input", { placeholder: "+ Tag", size: 10, class: "taginput", onkeydown: async (e) => {
      if (e.key !== "Enter" || !e.target.value.trim()) return;
      const tag = e.target.value.trim();
      if (e.shiftKey) { // Umschalt+Enter: ohne Rückfrage für alle Mails dieses Absenders
        await call("add_tag", { id: m.id, tag, wholeSender: m.addr });
        if (!m.tags.includes(tag)) m.tags.push(tag);
        renderTags(); refreshStatus(); loadList();
        toast(`„${tag}“ gilt jetzt für alle Mails von ${m.name || m.addr}.`);
      } else {
        await assignTag(m, tag);
      }
    } })
  );
  box.querySelector("input").title = "Enter: Tag setzen (Quire fragt nach dem Absender) · Umschalt+Enter: direkt für alle Mails dieses Absenders";
  renderSuggestions();
}

// Vorschläge: Tags, die der Absender schon hat, vorhandene Tags, die im Text vorkommen, und
// häufige Stichwörter. Alles lokal, nichts verlässt das Gerät.
const STOP = new Set(("Diese Dieser Dieses Diesen Dieser Dazu Damit Dafür Dabei Danach Doch Dann Denn Deine Deiner Dein Euch Eure Eurer Einen Einer Eines Einem Eine Haben Heute Immer Jetzt Jeder Jede Jedes Kann Kannst Können Machen Mehr Mein Meine Nach Nicht Noch Oder Schon Sein Seine Sich Sind Sondern Über Unser Unsere Viele Wenn Werden Wieder Wird Wurde Wurden Zwischen Hier Hallo Liebe Lieber Grüße Gruß Newsletter Abmelden Browser Online Anzeige Impressum Datenschutz Zeit Jahr Jahre Mail Link Links Kommentar Teilen Lesen Weiter Mehr Alle Auch Aber Als Bei Für Mit Von Und Wir Sie Der Die Das Den Dem Des Ein Ist Zum Zur Aus Nur Wie Was Wer Wo Sehr Ganz Gibt Gerade Neue Neuen Neuer Neues").split(/\s+/));

async function suggestTags() {
  const m = state.current.message.row;
  const have = new Set(m.tags.map((t) => t.toLowerCase()));
  const text = $("#body").textContent + " " + (decodeEntities(m.subject) + " ").repeat(3);
  const lower = text.toLowerCase();
  const out = [];
  const add = (t, kind) => { if (t && !have.has(t.toLowerCase()) && !out.some((o) => o.tag.toLowerCase() === t.toLowerCase())) out.push({ tag: t, kind }); };
  (await call("sender_tags", { addr: m.addr })).forEach((t) => add(t, "absender"));
  (state.status.tags || []).forEach((t) => { if (lower.includes(t.tag.toLowerCase())) add(t.tag, "vorhanden"); });
  const sender = new Set(((m.name || "") + " " + m.addr).toLowerCase().split(/[^\p{L}]+/u));
  const freq = new Map();
  for (const w of text.match(/\p{Lu}[\p{L}-]{4,}/gu) || []) {
    if (STOP.has(w) || sender.has(w.toLowerCase())) continue;
    freq.set(w, (freq.get(w) || 0) + 1);
  }
  [...freq].filter(([, n]) => n >= 4).sort((a, b) => b[1] - a[1]).slice(0, 3).forEach(([w]) => add(w, "stichwort"));
  return out.slice(0, 6);
}

async function renderSuggestions() {
  const id = state.current?.message.row.id;
  const sugg = await suggestTags();
  if (state.current?.message.row.id !== id) return; // inzwischen andere Mail geöffnet
  const box = $("#a-suggest");
  box.replaceChildren(...(sugg.length ? [
    el("span", { text: "Vorschläge:" }),
    ...sugg.map((s) => el("button", { class: "tag sug", title: { absender: "Hat dieser Absender sonst auch", vorhanden: "Bestehender Tag, passt zum Text", stichwort: "Häufiges Stichwort im Text" }[s.kind], text: "+ " + s.tag, onclick: () => assignTag(state.current.message.row, s.tag) })),
  ] : []));
}

// Entscheidung für „Zu prüfen“
async function decide(yes) {
  const m = state.current.message.row;
  await call("decide_sender", { addr: m.addr, isNewsletter: yes });
  toast(yes ? `${m.name || m.addr} landet künftig im Lesestapel.` : `${m.name || m.addr} wird künftig ignoriert.`);
  $("#decide").hidden = true;
  state.current = null;
  $("#article").hidden = true;
  showSenderBar(false);
  $("#empty").hidden = false;
  await refreshStatus();
  await loadList();
}
$("#yes").onclick = () => decide(true);
$("#no").onclick = () => decide(false);

// --- Markierungen --------------------------------------------------------------------------------

const palette = $("#palette");
let paletteTarget = null; // { start, end, text } oder { hid }

function textNodes(root) {
  const w = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  const nodes = [];
  let n;
  while ((n = w.nextNode())) nodes.push(n);
  return nodes;
}

function offsetOf(root, node, off) {
  let total = 0;
  for (const t of textNodes(root)) {
    if (t === node) return total + off;
    total += t.nodeValue.length;
  }
  return total;
}

function wrapOffsets(root, start, end, color, hid) {
  let pos = 0;
  for (const t of textNodes(root)) {
    const len = t.nodeValue.length;
    const s = Math.max(start, pos), e = Math.min(end, pos + len);
    if (s < e && t.nodeValue.slice(s - pos, e - pos).trim() !== "") {
      let node = t;
      if (e - pos < len) node.splitText(e - pos);
      if (s - pos > 0) node = node.splitText(s - pos);
      const mark = document.createElement("mark");
      mark.dataset.color = color;
      mark.dataset.hid = hid;
      node.parentNode.replaceChild(mark, node);
      mark.appendChild(node);
    }
    pos += len;
    if (pos >= end) break;
  }
}

function applyHighlights() {
  const body = $("#body");
  for (const h of state.current.highlights) {
    const full = textNodes(body).map((t) => t.nodeValue).join("");
    const pattern = h.text.trim().split(/\s+/).map((w) => w.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")).join("\\s+");
    if (!pattern) continue;
    const m = new RegExp(pattern).exec(full);
    if (m) wrapOffsets(body, m.index, m.index + m[0].length, h.color, h.id);
  }
}

document.addEventListener("mouseup", (e) => {
  if (palette.contains(e.target)) return;
  setTimeout(() => {
    const sel = window.getSelection();
    const body = $("#body");
    if (!sel || sel.isCollapsed || !body.contains(sel.anchorNode) || !body.contains(sel.focusNode)) {
      if (!e.target.closest?.("mark[data-hid]")) palette.hidden = true;
      return;
    }
    const range = sel.getRangeAt(0);
    const a = offsetOf(body, range.startContainer, range.startOffset);
    const b = offsetOf(body, range.endContainer, range.endOffset);
    paletteTarget = { start: Math.min(a, b), end: Math.max(a, b), text: sel.toString() };
    showPalette(range.getBoundingClientRect(), null);
  }, 0);
});

function showPalette(rect, hid) {
  $("#unmark").hidden = !hid;
  palette.querySelectorAll("button[data-color]").forEach((b) => (b.hidden = !!hid));
  if (hid) paletteTarget = { hid: +hid };
  palette.hidden = false;
  palette.style.top = Math.max(8, rect.top - 50) + "px";
  palette.style.left = Math.max(8, rect.left + rect.width / 2 - 70) + "px";
}

palette.addEventListener("click", async (e) => {
  const btn = e.target.closest("button");
  if (!btn || !paletteTarget) return;
  const msg = state.current.message.row;
  if (btn.id === "unmark") {
    await call("delete_highlight", { id: paletteTarget.hid });
    state.current.highlights = state.current.highlights.filter((h) => h.id !== paletteTarget.hid);
    renderBody();
  } else if (btn.dataset.color) {
    const { start, end, text } = paletteTarget;
    const clean = text.replace(/\s+/g, " ").trim().slice(0, 600);
    if (!clean) return;
    const id = await call("add_highlight", { id: msg.id, text: clean, color: btn.dataset.color });
    state.current.highlights.push({ id, msg_id: msg.id, text: clean, color: btn.dataset.color });
    wrapOffsets($("#body"), start, end, btn.dataset.color, id);
    window.getSelection().removeAllRanges();
  }
  palette.hidden = true;
  paletteTarget = null;
});

// --- Absender prüfen & Markierungen als Seiten -----------------------------------------------------

function closePanel() {
  $("#panel").hidden = true;
  $("#app").classList.remove("panel-open");
}
function openPanel() {
  $("#panel").hidden = false;
  $("#app").classList.add("panel-open");
  renderSide();
}

// Pro Absender mit einem Klick entscheiden. Jede Entscheidung merkt sich Quire und nutzt sie
// auch beim „Export für Auswertung“, um die Erkennung zu verbessern.
async function renderSendersPanel() {
  openPanel();
  const panel = $("#panel");
  const keepScroll = panel.scrollTop;
  const data = await call("list_senders");
  const tab = state.senderTab;
  const count = (s) => data.senders.filter((x) => x.status === s).length;
  const decide = async (addr, yes) => {
    await call("decide_sender", { addr, isNewsletter: yes });
    await refreshStatus();
    renderSendersPanel();
  };

  const input = el("input", { placeholder: "name@newsletter.de oder @domain.de", spellcheck: "false" });
  const add = async (rule) => {
    try {
      await invoke("add_rule", { pattern: input.value, rule });
      toast(rule === "allow" ? "Absender wird künftig gelesen." : "Absender wird künftig ignoriert.");
      await refreshStatus();
      renderSendersPanel();
    } catch (e) { toast(String(e), 6000); }
  };

  const tabs = el("div", { class: "tabs" },
    ...[["zu_pruefen", "Zu prüfen"], ["stapel", "Lesestapel"], ["ignorieren", "Ignoriert"]].map(([key, label]) =>
      el("button", { class: tab === key ? "active" : "", text: `${label} (${count(key)})`, onclick: () => { state.senderTab = key; renderSendersPanel(); } })),
    el("button", { class: tab === "regeln" ? "active" : "", text: `Regeln (${data.rules.length})`, onclick: () => { state.senderTab = "regeln"; renderSendersPanel(); } })
  );

  let rows;
  if (tab === "regeln") {
    rows = data.rules.length
      ? data.rules.map((r) =>
          el("div", { class: "row" },
            el("div", { class: "who" }, el("b", { text: r.pattern }), el("small", { text: r.rule === "allow" ? "Immer lesen" : "Immer ignorieren" })),
            el("button", { text: "Regel löschen", onclick: async () => { await call("clear_rule", { pattern: r.pattern }); renderSendersPanel(); } })))
      : [el("p", { class: "muted", text: "Noch keine Regeln. Trage oben eine Adresse oder Domain ein." })];
  } else {
    const list = data.senders.filter((s) => s.status === tab);
    rows = list.length
      ? list.map((s) =>
          el("div", { class: "row" },
            el("div", { class: "who" },
              el("b", { text: s.name || s.addr }),
              el("small", { text: `${s.addr} · ${s.count} Mails` + (s.learned !== null || s.rule ? " · von dir entschieden" : "") }),
              el("div", { class: "subjects" }, s.subjects.map((t) => el("span", { text: decodeEntities(t) })))),
            el("button", { class: s.status === "stapel" ? "on" : "", text: "Newsletter", onclick: () => decide(s.addr, true) }),
            el("button", { class: s.status === "ignorieren" ? "on" : "", text: "Kein Newsletter", onclick: () => decide(s.addr, false) })))
      : [el("p", { class: "muted", text: tab === "zu_pruefen" ? "Nichts zu prüfen." : "Hier ist noch nichts." })];
  }

  panel.replaceChildren(
    el("h2", { text: "Absender prüfen" }),
    el("p", { class: "muted", text: "Entscheide pro Absender mit einem Klick. Die Entscheidung gilt für alle Mails dieses Absenders, jetzt und künftig. Eine Domain (@beispiel.de) gilt für alle Adressen dieser Domain." }),
    el("div", { class: "addbox" }, input, el("button", { class: "primary", text: "Immer lesen", onclick: () => add("allow") }), el("button", { text: "Immer ignorieren", onclick: () => add("block") })),
    tabs,
    ...rows
  );
  panel.scrollTop = keepScroll;
}
$("#go-senders").onclick = () => renderSendersPanel();

$("#go-highlights").onclick = async () => {
  openPanel();
  const list = await call("all_highlights");
  $("#panel").replaceChildren(
    el("h2", { text: "Markierungen" }),
    el("p", { class: "muted", text: list.length ? "Alle deine Markierungen. Ein Klick öffnet die Ausgabe." : "Markiere beim Lesen einen Text, dann erscheint die Farbauswahl." }),
    ...list.map((h) =>
      el("div", { class: "row" },
        el("div", { class: "who" },
          el("div", { class: "hl", "data-color": h.color, text: h.text }),
          el("small", { text: decodeEntities(h.subject) })
        ),
        el("button", { text: "Öffnen", onclick: () => openMessage(h.msgId) }),
        el("button", { text: "Löschen", onclick: async () => { await call("delete_highlight", { id: h.id }); $("#go-highlights").click(); } })
      )
    )
  );
};

boot();
