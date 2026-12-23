// Playlists, setups, the schedule, app rules and hotkeys. Every change is sent to the engine at
// once; the engine checks it and is the only place where it is stored.

// --- pages -------------------------------------------------------------------------------------

function goTo(page) {
  for (const p of document.querySelectorAll("[data-page]")) p.hidden = p.dataset.page !== page;
  for (const b of document.querySelectorAll("[data-goto]")) {
    if (b.dataset.goto === page) b.setAttribute("aria-current", "page");
    else b.removeAttribute("aria-current");
  }
  scrollTo(0, 0);
}
for (const b of document.querySelectorAll("[data-goto]")) b.onclick = () => goTo(b.dataset.goto);

// --- small helpers -----------------------------------------------------------------------------

/** el("button", { className: "x", onclick }, "text", child...) */
function el(tag, props = {}, ...children) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (k.startsWith("aria-") || k === "role") e.setAttribute(k, v);
    else e[k] = v;
  }
  e.append(...children);
  return e;
}

const byPath = (path) => libraryItems.find((i) => i.path === path);
const nameOf = (path) => byPath(path)?.name ?? fileName(path);

let turn = Promise.resolve();
let waiting = 0;

/** Runs jobs one after another, so that quick clicks never overwrite each other's changes. */
function inTurn(job) {
  waiting++;
  turn = turn.then(job).catch((e) => toast(String(e), true)).then(async () => {
    if (--waiting) return;
    drawn = "";
    await refreshStatus();
  });
  return turn;
}

/** Changes the settings: `change` edits a copy of what the engine has now, or returns false. */
function edit(change, okText) {
  return inTurn(async () => {
    const auto = structuredClone((await invoke("status")).auto);
    if (change(auto) === false) return;
    await invoke("set_auto", { auto });
    if (okText) toast(okText);
  });
}

/** Runs a command, then shows what became of it. */
async function act(cmd, args, okText) {
  await inTurn(() => run(cmd, typeof args === "function" ? args() : args, okText).catch(() => {}));
  setTimeout(refreshStatus, 300);
}

/** Removes the entry `matches` finds, looking at position `i` first. A second click finds nothing. */
function removeAt(list, i, matches) {
  const at = list[i] && matches(list[i]) ? i : list.findIndex(matches);
  if (at < 0) return false;
  list.splice(at, 1);
}

function picker(options, value, onchange, label) {
  const s = el("select", { "aria-label": label }, ...options.map(([v, text]) => el("option", { value: v, textContent: text })));
  s.value = value;
  s.onchange = () => onchange(s.value);
  return s;
}

/**
 * Lets the children of `list` be reordered, by dragging their `.grip` or with the arrow keys on it.
 * Pointer events, because the app window keeps the browser's own drag and drop for files.
 */
function sortable(list, move) {
  const items = () => [...list.children];
  for (const item of items()) {
    const grip = item.querySelector(".grip");
    grip.onkeydown = (ev) => {
      const step = { ArrowLeft: -1, ArrowUp: -1, ArrowRight: 1, ArrowDown: 1 }[ev.key];
      const from = items().indexOf(item);
      const to = from + step;
      if (!step || to < 0 || to >= items().length) return;
      ev.preventDefault();
      // Move the neighbour, so that the grip keeps the focus for the next key press.
      if (step > 0) item.before(items()[to]);
      else item.after(items()[to]);
      refocus = { list: list.id, index: to };
      move(from, to);
    };
    grip.onpointerdown = (ev) => {
      if (ev.button !== 0) return;
      ev.preventDefault();
      grip.setPointerCapture(ev.pointerId);
      const from = items().indexOf(item);
      dragging = true;
      item.classList.add("dragged");
      grip.onpointermove = (e) => {
        const over = items().find((o) => {
          const r = o.getBoundingClientRect();
          return o !== item && e.clientX >= r.left && e.clientX <= r.right && e.clientY >= r.top && e.clientY <= r.bottom;
        });
        if (!over) return;
        // Move the others around the dragged one: moving that one itself would end the drag.
        const all = items();
        const [a, b] = [all.indexOf(item), all.indexOf(over)];
        if (b > a) item.before(...all.slice(a + 1, b + 1));
        else item.after(...all.slice(b, a));
      };
      const end = () => {
        grip.onpointermove = grip.onpointerup = grip.onpointercancel = null;
        item.classList.remove("dragged");
        dragging = false;
        const to = items().indexOf(item);
        if (to !== from) move(from, to);
      };
      grip.onpointerup = end;
      grip.onpointercancel = end;
    };
  }
}

function moved(array, from, to) {
  array.splice(to, 0, ...array.splice(from, 1));
}

function grip(label) {
  return el("button", { className: "grip", "aria-label": `${label}: drag, or use the arrow keys, to move it`, title: "Drag to reorder" });
}

let dragging = false;
let refocus = null; // the grip to focus after redrawing, when it was moved with the keyboard
let drawn = ""; // what the pages were drawn from, to leave them alone while nothing changed

function renderAuto() {
  if (!status || dragging || waiting) return; // what is on the page is ahead of the engine then
  const from = JSON.stringify([status.auto, status.notes, status.monitors.map((m) => m.device), libraryItems.map((i) => i.path)]);
  if (from === drawn) return;
  const focus = document.activeElement;
  if (focus?.matches("input[type=text], input[type=number], input[type=time]") && focus.closest(".live")) return; // don't take away what is being typed
  drawn = from;
  renderPlaylists(status.auto);
  renderSetups(status.auto);
  renderSchedule(status.auto);
  renderRules(status.auto);
  renderHotkeys(status.auto);
  if (refocus) {
    document.getElementById(refocus.list)?.children[refocus.index]?.querySelector(".grip")?.focus();
    refocus = null;
  }
}

// --- playlists ---------------------------------------------------------------------------------

const UNITS = [["1", "seconds"], ["60", "minutes"], ["3600", "hours"]];

function renderPlaylists(auto) {
  $("no-playlists").hidden = auto.playlists.length > 0;
  $("playlists").replaceChildren(...auto.playlists.map((p, i) => playlistCard(p, i, auto)));
  auto.playlists.forEach((p, i) => {
    sortable($(`items-${i}`), (from, to) => edit((a) => moved(find(a, p.name).items, from, to)));
  });
}

const renamed = new Map(); // old name to new name, for clicks on a card drawn before the rename

function find(auto, name) {
  const p = auto.playlists.find((x) => x.name === name);
  return p || !renamed.has(name) ? p : find(auto, renamed.get(name));
}

function playlistCard(p, index, auto) {
  const unit = [3600, 60, 1].find((u) => p.every_secs % u === 0);
  const amount = el("input", { type: "number", min: 1, max: 9999, value: p.every_secs / unit, "aria-label": "How long each wallpaper stays" });
  const setEvery = (n, u) => {
    const secs = Math.min(86400, Math.max(10, Math.round(Number(n)) * Number(u) || 10));
    amount.blur();
    edit((a) => { find(a, p.name).every_secs = secs; });
  };
  amount.onchange = () => setEvery(amount.value, unit);

  const name = el("input", { type: "text", value: p.name, className: "name-input", "aria-label": "Playlist name" });
  name.onchange = () => {
    const to = name.value.trim();
    name.blur();
    edit((a) => {
      if (!to || (to !== p.name && find(a, to))) throw to ? `There is already a playlist called ${to}` : "A playlist needs a name";
      if (to === p.name) return false;
      find(a, p.name).name = to;
      renamed.delete(to);
      renamed.set(p.name, to);
      // Everything that points at it moves along.
      for (const u of a.playing) if (u.playlist === p.name) u.playlist = to;
      for (const s of a.setups) for (const w of s.shows) if (w.playlist === p.name) w.playlist = to;
    });
  };

  const on = auto.playing.filter((u) => u.playlist === p.name).map((u) => u.monitor);
  const screens = [["*", "All screens"], ...status.monitors.map((m) => [m.device, `Screen ${m.index}`])];
  const where = screens.filter(([d]) => on.includes(d)).map(([, n]) => n);
  const target = picker(status.monitors.length > 1 ? screens : screens.slice(0, 1), on[0] ?? "*", () => {}, "Where to play it");
  const play = el("button", { className: "primary", textContent: "Play", disabled: !p.items.length, onclick: () => act("use_playlist", () => ({ monitor: target.value, name: renamed.get(p.name) ?? p.name }), `Playing ${p.name}`) });
  const stop = el("button", { textContent: "Stop", hidden: !on.length, onclick: () => inTurn(async () => {
    for (const monitor of on) await run("use_playlist", { monitor, name: null }).catch(() => {});
  }) });

  const items = el("div", { id: `items-${index}`, className: "strip" }, ...p.items.map((path, i) => {
    const thumb = byPath(path)?.thumb;
    const art = el("button", { className: "grip thumb", "aria-label": `${nameOf(path)}, ${i + 1} of ${p.items.length}: drag, or use the arrow keys, to move it`, title: path });
    if (thumb) art.append(el("img", { src: thumb, alt: "", draggable: false }));
    return el("div", { className: "tile" }, art, el("span", { className: "tile-name", textContent: nameOf(path) }),
      el("button", { className: "tile-remove", textContent: "×", "aria-label": `Remove ${nameOf(path)} from the playlist`, onclick: () => edit((a) => removeAt(find(a, p.name).items, i, (x) => x === path)) }));
  }));

  return el("article", { className: "panel live" },
    el("div", { className: "panel-head" }, name, el("span", { className: "on-screens", textContent: where.length ? `Playing on ${where.join(", ").toLowerCase()}` : "" }),
      el("div", { className: "actions" }, target, play, stop)),
    items,
    el("p", { className: "hint", textContent: "Nothing in it yet.", hidden: p.items.length > 0 }),
    el("div", { className: "panel-foot" },
      el("button", { textContent: "Add wallpapers", onclick: () => openPicker(p.name) }),
      el("span", { className: "field" }, "Change every", amount, picker(UNITS, String(unit), (u) => setEvery(amount.value, u), "Unit")),
      el("label", { className: "field" }, "Shuffle", el("input", { type: "checkbox", role: "switch", checked: p.shuffle, onchange: (e) => { const on = e.target.checked; edit((a) => { find(a, p.name).shuffle = on; }); } })),
      el("button", { className: "danger push", textContent: "Delete", onclick: () => edit((a) => { a.playlists = a.playlists.filter((x) => x !== find(a, p.name)); }, `Deleted ${p.name}`) })));
}

function freeName(base, taken) {
  let n = 1;
  while (taken.includes(`${base} ${n}`)) n++;
  return `${base} ${n}`;
}

$("new-playlist").onclick = () => edit((a) => {
  a.playlists.push({ name: freeName("Playlist", a.playlists.map((p) => p.name)), items: [], every_secs: 1800, shuffle: false });
});

function openPicker(name) {
  const chosen = new Set();
  $("picker-title").textContent = `Add to ${name}`;
  $("picker-grid").replaceChildren(...libraryItems.map((item) => {
    const b = el("button", { className: "pick", "aria-pressed": "false", title: item.name }, el("span", { className: "thumb" }), el("span", { className: "tile-name", textContent: item.name }));
    if (item.thumb) b.firstChild.append(el("img", { src: item.thumb, alt: "" }));
    b.onclick = () => {
      if (!chosen.delete(item.path)) chosen.add(item.path);
      b.setAttribute("aria-pressed", String(chosen.has(item.path)));
      $("picker-add").textContent = chosen.size ? `Add ${chosen.size}` : "Add";
      $("picker-add").disabled = !chosen.size;
    };
    return b;
  }));
  if (!libraryItems.length) $("picker-grid").append(el("p", { className: "hint", textContent: "Your library is empty. Add files on the Wallpapers page first." }));
  $("picker-add").textContent = "Add";
  $("picker-add").disabled = true;
  $("picker-add").onclick = () => {
    $("picker").close();
    edit((a) => { find(a, name).items.push(...chosen); });
  };
  $("picker").showModal();
}
$("picker-cancel").onclick = () => $("picker").close();

// --- setups and schedule -----------------------------------------------------------------------

function describeSetup(s) {
  const what = (w) => (w.playlist ? `playlist ${w.playlist}` : nameOf(w.path));
  const screen = (d) => status.monitors.find((m) => m.device === d);
  return s.shows.map((w) => (w.monitor === "*" ? what(w) : `${screen(w.monitor) ? `Screen ${screen(w.monitor).index}` : w.monitor}: ${what(w)}`)).join(", ");
}

const NO_SETUPS = "Save a setup first, on the Schedule page.";

function renderSetups(auto) {
  const rows = auto.setups.map((s) => el("div", { className: "row still" },
    el("span", { className: "row-text" }, s.name, el("small", { textContent: describeSetup(s) })),
    el("span", { className: "actions" },
      el("button", { textContent: "Use now", onclick: () => act("load_setup", { name: s.name }, `${s.name} is on`) }),
      el("button", { className: "danger", textContent: "Delete", "aria-label": `Delete ${s.name}`, onclick: () => {
        const used = auto.rules.some((r) => r.setup === s.name) || auto.schedule.slots.some((x) => x.setup === s.name) || [auto.schedule.light, auto.schedule.dark].includes(s.name);
        if (used) return toast(`${s.name} is used by the schedule or an app rule. Change that first.`, true);
        edit((a) => { a.setups = a.setups.filter((x) => x.name !== s.name); }, `Deleted ${s.name}`);
      } }))));
  if (!rows.length) rows.push(el("p", { className: "row still hint", textContent: "No setups yet. Arrange your screens the way you like, then save them here." }));
  $("setups").replaceChildren(...rows);
}

$("setup-form").onsubmit = async (ev) => {
  ev.preventDefault();
  const name = $("setup-name").value.trim();
  const replaces = status?.auto.setups.some((s) => s.name === name);
  await act("save_setup", { name }, replaces ? `Updated ${name}` : `Saved ${name}`);
  $("setup-name").value = "";
};

/** A list of setups to choose from. One that was deleted still shows, marked. */
function setupPicker(auto, value, onchange, label, extra = []) {
  const names = auto.setups.map((s) => s.name);
  const options = [...extra, ...names.map((n) => [n, n])];
  if (value && !options.some(([v]) => v === value)) options.push([value, `${value} (deleted)`]);
  return picker(options, value, onchange, label);
}

/** The time slot that was drawn as `slot`. Its time may just have been changed. */
const slotNow = (a, slot, i) => a.schedule.slots.find((x) => x.at === slot.at) ?? a.schedule.slots[i];

function renderSchedule(auto) {
  const s = auto.schedule;
  $("schedule-mode").value = s.mode;
  const box = $("schedule");
  box.classList.add("live");
  if (s.mode === "off") {
    box.replaceChildren(el("p", { className: "row still hint", textContent: "Off. Your screens only change when you, a playlist or an app rule change them." }));
  } else if (!auto.setups.length) {
    box.replaceChildren(el("p", { className: "row still hint", textContent: "Save a setup above first. The schedule switches between setups." }));
  } else if (s.mode === "system") {
    const row = (key, label) => el("div", { className: "row still" }, el("span", { className: "row-text", textContent: label }),
      setupPicker(auto, s[key], (v) => edit((a) => { a.schedule[key] = v; }), label, [["", "Leave as it is"]]));
    box.replaceChildren(row("light", "While the light theme is on"), row("dark", "While the dark theme is on"));
  } else {
    const rows = s.slots.map((slot, i) => {
      const at = el("input", { type: "time", value: slot.at, "aria-label": "Starts at" });
      at.onblur = () => { if (at.value && at.value !== slot.at) edit((a) => { slotNow(a, slot, i).at = at.value; }); };
      at.onkeydown = (ev) => { if (ev.key === "Enter") at.blur(); };
      return el("div", { className: "row still" }, el("span", { className: "field" }, "From", at, "show", setupPicker(auto, slot.setup, (v) => edit((a) => { slotNow(a, slot, i).setup = v; }), `Setup from ${slot.at}`)),
        el("button", { className: "danger", textContent: "Remove", "aria-label": `Remove ${slot.at}`, onclick: () => edit((a) => removeAt(a.schedule.slots, i, (x) => x.at === slot.at)) }));
    });
    rows.push(el("div", { className: "row still" }, el("span", { className: "hint", textContent: "Each one lasts until the next, also past midnight." }),
      el("button", { textContent: "Add a time", onclick: () => edit((a) => {
        const free = ["07:00", "19:00", "12:00", "22:00", ...Array.from({ length: 24 }, (_, h) => `${String(h).padStart(2, "0")}:30`)].find((t) => !a.schedule.slots.some((x) => x.at === t));
        a.schedule.slots.push({ at: free, setup: a.setups[Math.min(a.schedule.slots.length, a.setups.length - 1)].name });
      }) })));
    box.replaceChildren(...rows);
  }
}
$("schedule-mode").onchange = (e) => { const mode = e.target.value; edit((a) => { a.schedule.mode = mode; }); };

// --- app rules ---------------------------------------------------------------------------------

const PAUSE = "\u0000pause"; // can't be the name of a setup

function renderRules(auto) {
  const rows = auto.rules.map((r, i) => el("div", { className: "row still" }, grip(r.app),
    el("span", { className: "row-text grow", textContent: r.app }),
    setupPicker(auto, r.pause ? PAUSE : r.setup, (v) => edit((a) => { a.rules[a.rules.findIndex((x) => x.app === r.app)] = v === PAUSE ? { app: r.app, pause: true } : { app: r.app, setup: v, pause: false }; }), `While ${r.app} runs`, [[PAUSE, "Pause the wallpaper"]]),
    el("button", { className: "danger", textContent: "Remove", "aria-label": `Remove the rule for ${r.app}`, onclick: () => edit((a) => removeAt(a.rules, i, (x) => x.app === r.app)) })));
  if (rows.length) {
    $("rules").replaceChildren(...rows);
    sortable($("rules"), (from, to) => edit((a) => moved(a.rules, from, to)));
  } else {
    $("rules").replaceChildren(el("p", { className: "row still hint", textContent: auto.setups.length ? "No rules yet." : `No rules yet. To load a setup with a program: ${NO_SETUPS.toLowerCase()}` }));
  }
}

function addRule(app) {
  const key = (n) => n.toLowerCase().replace(/\.exe$/, "");
  edit((a) => {
    if (a.rules.some((r) => key(r.app) === key(app))) throw `There is already a rule for ${app}`;
    a.rules.push({ app, pause: true });
  });
}
$("new-rule").onclick = async () => {
  const picked = await dialog.open({ multiple: false, title: "Choose a program" });
  if (picked) addRule(fileName(picked));
};
$("rule-form").onsubmit = (ev) => {
  ev.preventDefault();
  addRule(fileName($("rule-app").value.trim()));
  $("rule-app").value = "";
};

// --- hotkeys -----------------------------------------------------------------------------------

const HOTKEYS = [["pause", "Pause or resume"], ["next", "Next wallpaper"], ["prev", "Previous wallpaper"]];

/** "Ctrl+Alt+Right" for a key press, or null while only Ctrl, Alt, Shift or Win are down. */
function keyName(ev) {
  const named = { ArrowLeft: "Left", ArrowRight: "Right", ArrowUp: "Up", ArrowDown: "Down", Space: "Space", PageUp: "PageUp", PageDown: "PageDown", Home: "Home", End: "End", Insert: "Insert", Delete: "Delete" };
  const key = named[ev.code] ?? /^(?:Key|Digit)(\w)$/.exec(ev.code)?.[1] ?? /^F\d+$/.exec(ev.code)?.[0];
  if (!key) return null;
  return [ev.ctrlKey && "Ctrl", ev.altKey && "Alt", ev.shiftKey && "Shift", ev.metaKey && "Win", key].filter(Boolean).join("+");
}

function renderHotkeys(auto) {
  $("hotkeys").replaceChildren(...HOTKEYS.map(([id, label]) => {
    const now = auto.hotkeys[id];
    const b = el("button", { className: "key", textContent: now || "Set", "aria-label": `${label}: ${now || "not set"}. Press to change` });
    const stop = () => {
      b.classList.remove("listening");
      b.textContent = now || "Set";
      b.onkeydown = b.onblur = null;
    };
    b.onclick = () => {
      b.classList.add("listening");
      b.textContent = "Press the keys";
      b.focus();
      b.onblur = stop;
      b.onkeydown = (ev) => {
        if (ev.key === "Tab" && !ev.ctrlKey && !ev.altKey) return;
        ev.preventDefault();
        if (ev.key === "Escape") return stop();
        const key = keyName(ev);
        if (!key) return;
        stop();
        edit((a) => { a.hotkeys[id] = key; });
      };
    };
    return el("div", { className: "row still" }, el("span", { className: "row-text", textContent: label }),
      el("span", { className: "actions" }, b, el("button", { className: "danger", textContent: "Clear", hidden: !now, "aria-label": `Clear the hotkey for ${label}`, onclick: () => edit((a) => { a.hotkeys[id] = ""; }) })));
  }));
  const problems = status.notes.filter((n) => /hotkey/i.test(n));
  $("hotkey-note").hidden = !problems.length;
  $("hotkey-note").textContent = problems.join("\n");
}
