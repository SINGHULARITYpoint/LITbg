// LITbg control panel. All state lives in the engine; this page only renders it.
const { invoke } = window.__TAURI__.core;
const dialog = window.__TAURI__.dialog;

const $ = (id) => document.getElementById(id);
let status = null;
let selected = "*"; // "*" = all screens, otherwise a device name
let toastTimer = null;

function toast(text, isError = false) {
  const t = $("toast");
  t.textContent = text;
  t.classList.toggle("error", isError);
  t.classList.remove("hidden");
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => t.classList.add("hidden"), isError ? 6000 : 3500);
}

async function run(cmd, args, okText) {
  try {
    const r = await invoke(cmd, args);
    if (okText) toast(okText);
    return r;
  } catch (e) {
    toast(String(e), true);
    throw e;
  }
}

function fileName(p) {
  return p ? p.split(/[\\/]/).pop() : "";
}

function renderStatus() {
  const s = status;
  const state = $("state");
  if (!s) {
    $("state-text").textContent = "Engine not running";
    state.className = "state";
    $("ram").textContent = "";
    return;
  }
  const label = s.user_paused ? "Paused" : s.paused ? "Paused, covered" : "Playing";
  $("state-text").textContent = label;
  state.className = "state " + (s.paused || s.user_paused ? "paused" : "playing");
  $("ram").textContent = s.web_ram_mb > 0 ? `${s.ram_mb.toFixed(1)} MB + ${Math.round(s.web_ram_mb)} MB web view` : `${s.ram_mb.toFixed(1)} MB`;
  $("ram").title = s.web_ram_mb > 0 ? "Engine memory, plus the web view used by HTML, picture and web-address wallpapers" : "Memory used by the wallpaper engine";
  $("pause").textContent = s.user_paused ? "Resume" : "Pause";
  $("maximized").checked = s.pause_on_maximized;
  $("battery").checked = s.pause_on_battery;
  const tbOk = s.taskbar !== "Windows only";
  // These three only exist on Windows.
  $("import").hidden = !tbOk;
  $("hotkeys-section").hidden = !tbOk;
  $("taskbar-row").hidden = !tbOk;
  $("taskbar-line-row").hidden = !tbOk;
  $("taskbar-max-row").hidden = !tbOk;
  if (tbOk) {
    if (document.activeElement !== $("taskbar-mode")) $("taskbar-mode").value = s.taskbar_mode || "off";
    if (document.activeElement !== $("taskbar-max")) $("taskbar-max").value = s.taskbar_maximized || "same";
    $("taskbar-line").checked = !!s.taskbar_hide_line;
    $("taskbar-note").textContent = s.taskbar && s.taskbar !== "off" ? "Now: " + s.taskbar : "Makes the Windows taskbar see-through, without a separate program.";
  }
  if (document.activeElement !== $("release")) $("release").value = s.release_after_secs;

  const box = $("monitors");
  box.replaceChildren();
  const all = document.createElement("button");
  all.className = "monitor" + (selected === "*" ? " selected" : "");
  all.innerHTML = `<div class="name">All screens</div><div class="what">${s.monitors.length === 1 ? "1 screen" : s.monitors.length + " screens"}</div>`;
  all.onclick = () => { selected = "*"; renderStatus(); renderLibrary(); };
  box.append(all);
  for (const m of s.monitors) {
    const b = document.createElement("button");
    b.className = "monitor" + (selected === m.device ? " selected" : "");
    const name = document.createElement("div");
    name.className = "name";
    name.innerHTML = `<span class="dot ${m.playing ? "on" : ""}"></span>Screen ${m.index}${m.primary ? " (main)" : ""}`;
    const res = document.createElement("div");
    res.className = "what";
    res.textContent = `${m.width} × ${m.height}`;
    const what = document.createElement("div");
    what.className = "what";
    what.textContent = m.path ? fileName(m.path) : "No wallpaper";
    what.title = m.path || "";
    b.append(name, res, what);
    if (m.why) {
      const why = document.createElement("div");
      why.className = "why";
      why.textContent = m.why;
      b.append(why);
    }
    b.onclick = () => { selected = m.device; renderStatus(); renderLibrary(); };
    box.append(b);
  }
}

let libraryItems = [];

function activePaths() {
  if (!status) return new Set();
  const mons = selected === "*" ? status.monitors : status.monitors.filter((m) => m.device === selected);
  return new Set(mons.map((m) => m.path).filter(Boolean));
}

function renderLibrary() {
  const grid = $("library");
  grid.replaceChildren();
  $("empty").classList.toggle("hidden", libraryItems.length > 0);
  $("web-note").classList.toggle("hidden", !libraryItems.some((i) => i.kind === "web page" || /\.(gif|webp|apng|avif)$/i.test(i.path)));
  const active = activePaths();
  for (const item of libraryItems) {
    const card = document.createElement("div");
    card.className = "card" + (active.has(item.path) ? " active" : "");
    const thumb = document.createElement("div");
    thumb.className = "thumb";
    if (item.thumb) {
      const img = document.createElement("img");
      img.src = item.thumb;
      img.alt = "";
      thumb.append(img);
    } else {
      thumb.setAttribute("aria-label", "No preview image"); // the placeholder art is the CSS background
    }
    if (active.has(item.path)) {
      const badge = document.createElement("span");
      badge.className = "badge";
      badge.textContent = "On screen";
      card.append(badge); // absolutely positioned over the thumbnail
    }
    const meta = document.createElement("div");
    meta.className = "meta";
    const title = document.createElement("span");
    title.className = "title";
    title.textContent = item.name;
    title.title = item.path;
    const size = document.createElement("span");
    size.className = "size num";
    size.textContent = item.size_mb < 0.1 ? "< 0.1 MB" : `${item.size_mb.toFixed(1)} MB`;
    meta.append(title, size);
    const kind = document.createElement("span");
    kind.className = "kind";
    kind.textContent = item.kind;
    card.append(kind);
    const remove = document.createElement("button");
    remove.className = "remove";
    remove.textContent = "Remove";
    remove.onclick = async (ev) => {
      ev.stopPropagation();
      if (active.has(item.path)) { toast("That wallpaper is on a screen right now. Pick another one first.", true); return; }
      await run("remove_wallpaper", { path: item.path }, `Removed ${item.name}`);
      await refreshLibrary();
    };
    card.append(thumb, meta, remove);
    card.onclick = async () => {
      const where = selected === "*" ? "all screens" : `screen ${status.monitors.find((m) => m.device === selected)?.index}`;
      await run("set_wallpaper", { monitor: selected, path: item.path }, `${item.name} on ${where}`);
      setTimeout(refreshStatus, 600);
    };
    grid.append(card);
  }
}

async function refreshStatus() {
  try {
    status = await invoke("status");
  } catch {
    status = null;
  }
  renderStatus();
  renderLibrary();
  renderAuto();
}

async function refreshLibrary() {
  libraryItems = await invoke("library");
  renderLibrary();
  renderAuto();
}

$("pause").onclick = async () => {
  if (!status) return;
  await run("set_paused", { paused: !status.user_paused });
  refreshStatus();
};

for (const [id, forward] of [["next", true], ["prev", false]]) {
  $(id).onclick = async () => {
    const said = await run("step_wallpaper", { monitor: selected, forward });
    if (said.length) toast(said.join("\n"));
    setTimeout(refreshStatus, 400);
  };
}

$("add").onclick = async () => {
  const picked = await dialog.open({
    multiple: true,
    title: "Add wallpapers to LITbg",
    filters: [
      { name: "Wallpapers", extensions: ["mp4", "m4v", "mkv", "webm", "mov", "avi", "wmv", "gif", "png", "jpg", "jpeg", "webp", "bmp", "apng", "avif", "html", "htm"] },
      { name: "Videos", extensions: ["mp4", "m4v", "mkv", "webm", "mov", "avi", "wmv"] },
      { name: "Pictures and GIFs", extensions: ["gif", "png", "jpg", "jpeg", "webp", "bmp", "apng", "avif"] },
      { name: "HTML pages", extensions: ["html", "htm"] },
    ],
  });
  if (!picked) return;
  const paths = Array.isArray(picked) ? picked : [picked];
  const n = await run("add_wallpapers", { paths });
  toast(n ? `Added ${n} wallpaper(s)` : "Those are already in the library");
  refreshLibrary();
};

$("add-folder").onclick = async () => {
  const picked = await dialog.open({ directory: true, multiple: false, title: "Choose a folder that contains index.html" });
  if (!picked) return;
  const n = await run("add_wallpapers", { paths: [picked] });
  toast(n ? "Added the HTML wallpaper" : "That folder is already in the library");
  refreshLibrary();
};

$("add-url").onclick = () => {
  $("url-form").classList.toggle("hidden");
  if (!$("url-form").classList.contains("hidden")) $("url-address").focus();
};
$("url-cancel").onclick = () => $("url-form").classList.add("hidden");
$("url-form").onsubmit = async (ev) => {
  ev.preventDefault();
  await run("add_web_address", { name: $("url-name").value, url: $("url-address").value }, "Added the web address");
  $("url-name").value = "";
  $("url-address").value = "";
  $("url-form").classList.add("hidden");
  refreshLibrary();
};

$("import").onclick = async () => {
  const msgs = await run("import_lively", {});
  toast(msgs.length ? msgs.slice(1).join("\n") || "Imported" : "Imported");
  await refreshLibrary();
  setTimeout(refreshStatus, 600);
};

$("maximized").onchange = (e) => run("set_settings", { pauseOnMaximized: e.target.checked }, "Saved");
$("taskbar-mode").onchange = (e) => run("set_taskbar", { mode: e.target.value }, "Saved");
$("taskbar-max").onchange = (e) => run("set_taskbar", { maximized: e.target.value }, "Saved");
$("taskbar-line").onchange = (e) => run("set_taskbar", { hideLine: e.target.checked }, "Saved");
$("battery").onchange = (e) => run("set_settings", { pauseOnBattery: e.target.checked }, "Saved");
$("release").onchange = (e) => run("set_settings", { releaseAfterSecs: Number(e.target.value) }, "Saved");
$("autostart").onchange = (e) =>
  run("set_autostart", { enable: e.target.checked }, e.target.checked ? "LITbg will start when you sign in" : "LITbg won't start when you sign in");

$("quit").onclick = async () => {
  await run("quit_engine", {}, "Wallpaper engine stopped. Your normal wallpaper is back.");
  setTimeout(refreshStatus, 800);
};

addEventListener("DOMContentLoaded", async () => {
  try {
    await invoke("ensure_engine");
  } catch (e) {
    toast(String(e), true);
  }
  $("autostart").checked = await invoke("autostart");
  await refreshStatus();
  await refreshLibrary();
  setInterval(refreshStatus, 3000);
});
