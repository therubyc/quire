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
  zu_pruefen: { label: "Zu prüfen", dot: "#B07A22" },
  ignorieren: { label: "Ignoriert", dot: "#9A948A" },
};

function loadSettings() {
  const base = { font: "Newsreader", size: 19, width: 680, theme: "paper", images: true, v: 2 };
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
}

function bindSettings() {
  const save = () => localStorage.setItem("quire.settings", JSON.stringify(state.settings));
  $("#font").onchange = (e) => { state.settings.font = e.target.value; applySettings(); save(); };
  $("#size").oninput = (e) => { state.settings.size = +e.target.value; applySettings(); save(); };
  $("#width").oninput = (e) => { state.settings.width = +e.target.value; applySettings(); save(); };
  $("#theme").onchange = (e) => { state.settings.theme = e.target.value; applySettings(); save(); };
  $("#images").onchange = (e) => { state.settings.images = e.target.checked; save(); renderBody(); };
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
      el("button", {
        class: "navitem" + (state.tag === t.tag && !panelOpen ? " active" : ""),
        onclick: () => { state.view = "stapel"; state.tag = t.tag; closePanel(); loadList(); renderSide(); },
      }, el("span", { class: "dot" }), el("span", { class: "lbl", text: t.tag }), el("span", { class: "n", text: t.count }))
    )
  );
  const ls = state.status.lastSync;
  if (ls && !$("#sync-info").textContent) {
    $("#sync-info").textContent = "Zuletzt: " + new Date(+ls * 1000).toLocaleString("de-DE", { dateStyle: "short", timeStyle: "short" });
  }
}

async function loadList() {
  state.list = await call("list_messages", { status: state.view, tag: state.tag });
  $("#list-title").textContent = state.tag ? `# ${state.tag}` : STATUS[state.view].label;
  renderList();
}

function renderList() {
  const q = $("#search").value.trim().toLowerCase();
  const rows = state.list
    .map((m) => ({ ...m, snippet: decodeEntities(m.snippet), subject: decodeEntities(m.subject) }))
    .filter((m) => !q || (m.subject + m.name + m.snippet).toLowerCase().includes(q));
  const box = $("#list");
  if (!rows.length) {
    box.replaceChildren(el("p", { class: "empty", text: state.view === "zu_pruefen" ? "Nichts zu prüfen." : q ? "Keine Treffer." : "Noch nichts da. Klicke links auf „Jetzt abgleichen“." }));
    return;
  }
  box.replaceChildren(
    ...rows.map((m) =>
      el("button", {
        class: "item" + (m.read ? "" : " unread") + (state.current?.message.row.id === m.id ? " active" : ""),
        "data-id": m.id,
        onclick: () => openMessage(m.id),
      },
        el("div", { class: "from" }, el("span", { text: m.name || m.addr }), el("span", { text: fmtDate(m.received) })),
        el("div", { class: "subj", text: m.subject || "(ohne Betreff)" }),
        el("div", { class: "snip", text: m.snippet }),
        m.tags.length ? el("div", { class: "tags" }, m.tags.map((t) => el("span", { class: "tag", text: t }))) : null
      )
    )
  );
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
    $("#empty").hidden = false;
    await refreshStatus();
    await loadList();
  };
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
      const all = e.shiftKey; // Umschalt+Enter: für alle Mails dieses Absenders
      await call("add_tag", { id: m.id, tag, wholeSender: all ? m.addr : null });
      if (!m.tags.includes(tag)) m.tags.push(tag);
      renderTags(); refreshStatus(); loadList();
      if (all) toast(`„${tag}“ gilt jetzt für alle Mails von ${m.name || m.addr}.`);
    } })
  );
  box.querySelector("input").title = "Enter: Tag setzen · Umschalt+Enter: für alle Mails dieses Absenders";
}

// Entscheidung für „Zu prüfen“
async function decide(yes) {
  const m = state.current.message.row;
  await call("decide_sender", { addr: m.addr, isNewsletter: yes });
  toast(yes ? `${m.name || m.addr} landet künftig im Lesestapel.` : `${m.name || m.addr} wird künftig ignoriert.`);
  $("#decide").hidden = true;
  state.current = null;
  $("#article").hidden = true;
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
