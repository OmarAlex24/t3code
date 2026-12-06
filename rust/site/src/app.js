// Browser entry. The page is prerendered by build.mjs; this re-renders regions on interaction
// and, when served over HTTP, polls progress.json so the page follows the pipeline live.
(function () {
  "use strict";

  const Model = window.T3RustModel;
  const Render = window.T3RustRender;
  const html = document.documentElement;
  const meta = { sourcePath: html.dataset.source || "progress.json" };
  const THEME_KEY = "t3-rust-theme";
  const SYNC_MS = 30000;
  const TICK_MS = 10000;

  let raw = {};
  try {
    raw = JSON.parse(document.getElementById("progress-data").textContent);
  } catch (_) {
    raw = {};
  }
  let rawText = JSON.stringify(raw);
  let model = Model.normalize(raw);
  let state = Render.initialState(model);

  const regionEls = {};
  document.querySelectorAll("[data-region]").forEach((el) => {
    regionEls[el.dataset.region] = el;
  });

  // `sync` is owned by the live indicator below, not by the renderer.
  function paint(names, opts) {
    const restore = !opts || opts.restore !== false;
    const active = document.activeElement;
    const key =
      active && active.dataset && active.dataset.action
        ? `[data-action="${active.dataset.action}"]` +
          (active.dataset.value !== undefined ? `[data-value="${active.dataset.value}"]` : "") +
          (active.dataset.phase ? `[data-phase="${active.dataset.phase}"]` : "")
        : null;
    const out = Render.regions(model, state, meta);
    (names || Object.keys(out)).forEach((name) => {
      const el = regionEls[name];
      if (!el || name === "sync") return;
      const open = {};
      if (restore)
        el.querySelectorAll("details[data-key]").forEach((d) => {
          open[d.dataset.key] = d.open;
        });
      el.innerHTML = out[name];
      if (restore)
        el.querySelectorAll("details[data-key]").forEach((d) => {
          if (d.dataset.key in open) d.open = open[d.dataset.key];
        });
    });
    if (key && !document.body.contains(active)) {
      const next = Array.from(document.querySelectorAll(key)).find(
        (el) => el.getClientRects().length,
      );
      if (next) next.focus({ preventScroll: true });
    }
    tick();
  }

  // Tabs: without JS every panel is shown in turn; with JS one shows at a time.
  const tabs = Array.from(document.querySelectorAll('[role="tab"]'));
  function showTab(panelId, focus) {
    const tab = tabs.find((t) => t.getAttribute("aria-controls") === panelId);
    if (!tab) return;
    tabs.forEach((t) => {
      const on = t === tab;
      t.setAttribute("aria-selected", String(on));
      t.tabIndex = on ? 0 : -1;
      const panel = document.getElementById(t.getAttribute("aria-controls"));
      if (panel) panel.classList.toggle("is-active", on);
    });
    if (focus) tab.focus();
  }
  tabs.forEach((tab, i) => {
    tab.addEventListener("click", () => {
      showTab(tab.getAttribute("aria-controls"));
      history.replaceState(null, "", "#" + tab.getAttribute("aria-controls"));
    });
    tab.addEventListener("keydown", (event) => {
      const last = tabs.length - 1;
      const to =
        event.key === "ArrowRight"
          ? i === last
            ? 0
            : i + 1
          : event.key === "ArrowLeft"
            ? i === 0
              ? last
              : i - 1
            : event.key === "Home"
              ? 0
              : event.key === "End"
                ? last
                : null;
      if (to === null) return;
      event.preventDefault();
      showTab(tabs[to].getAttribute("aria-controls"), true);
    });
  });
  function route() {
    const id = decodeURIComponent(location.hash.slice(1));
    const target = id && document.getElementById(id);
    if (!target) return;
    const panel = target.closest('[role="tabpanel"]');
    if (panel) {
      showTab(panel.id);
      target.scrollIntoView();
    }
  }
  window.addEventListener("hashchange", route);
  route();

  function openPhase(id) {
    showTab("roadmap");
    const d = document.querySelector(`details.ph[data-phase="${id}"]`);
    if (!d) return;
    d.open = true;
    d.scrollIntoView({ block: "start" });
    const summary = d.querySelector("summary");
    if (summary) summary.focus({ preventScroll: true });
  }

  function act(el) {
    const action = el.dataset.action;
    if (action === "filter-status") {
      state.status = el.dataset.value;
      paint(["plan"], { restore: false });
    } else if (action === "clear-filters") {
      state.status = "all";
      paint(["plan"], { restore: false });
      const first = document.querySelector('[data-action="filter-status"]');
      if (first) first.focus({ preventScroll: true });
    } else if (action === "rate") {
      state.rate = Number(el.dataset.value) || 0;
      paint(["cost"]);
    } else if (action === "focus") {
      state.focus = el.dataset.phase;
      if (state.status !== "all") {
        state.status = "all";
        paint(["plan"], { restore: false });
      }
      openPhase(el.dataset.phase);
    }
  }

  document.addEventListener("click", (event) => {
    const el = event.target.closest("[data-action]");
    if (el) act(el);
  });
  document.addEventListener("keydown", (event) => {
    if (event.key !== "Enter" && event.key !== " ") return;
    const el = event.target.closest('[data-action][role="button"]');
    if (!el) return;
    event.preventDefault();
    act(el);
  });

  const toggle = document.getElementById("theme-toggle");
  const themeColor = document.querySelector('meta[name="theme-color"]');
  function applyTheme(theme) {
    html.dataset.theme = theme;
    const next = theme === "dark" ? "light" : "dark";
    toggle.setAttribute("aria-label", `Switch to ${next} theme`);
    toggle.title = `Switch to ${next} theme`;
    if (themeColor) themeColor.content = theme === "dark" ? "#0c0d0e" : "#eceef0";
  }
  applyTheme(html.dataset.theme === "light" ? "light" : "dark");
  toggle.addEventListener("click", () => {
    const theme = html.dataset.theme === "dark" ? "light" : "dark";
    applyTheme(theme);
    try {
      localStorage.setItem(THEME_KEY, theme);
    } catch (_) {
      // Storage can be unavailable (private mode, some file:// contexts); the toggle still works.
    }
  });

  // Live sync. Text-only updates on a timer: nothing here animates or repaints continuously.
  const live = location.protocol === "http:" || location.protocol === "https:";
  const syncBox = document.getElementById("sync");
  const syncText = document.getElementById("sync-text");
  const refresh = document.getElementById("sync-refresh");
  const notice = document.getElementById("notice");
  const noticeText = document.getElementById("notice-text");
  const sync = { state: live ? "syncing" : "snapshot", at: null, inflight: false, timer: null };

  function ago(ms) {
    const s = Math.max(0, Math.round(ms / 1000));
    if (s < 10) return "just now";
    if (s < 60) return `${s}s ago`;
    const m = Math.round(s / 60);
    if (m < 60) return `${m}m ago`;
    const h = Math.round(m / 60);
    if (h < 48) return `${h}h ago`;
    return `${Math.round(h / 24)}d ago`;
  }

  function tick() {
    const t = Date.now();
    document.querySelectorAll("time[data-rel]").forEach((el) => {
      const at = Date.parse(el.getAttribute("datetime"));
      if (!isNaN(at)) el.textContent = el.dataset.rel + ago(t - at);
    });
    const updated = model.updatedAt ? ` · updated ${ago(t - Date.parse(model.updatedAt))}` : "";
    let text;
    if (sync.state === "snapshot") text = `Snapshot${updated}`;
    else if (sync.state === "syncing")
      text = sync.at ? `Syncing… · synced ${ago(t - sync.at)}` : "Syncing…";
    else if (sync.state === "live") text = `Live · synced ${ago(t - sync.at)}`;
    else
      text = sync.at ? `Offline · last synced ${ago(t - sync.at)}` : "Offline · showing snapshot";
    syncText.textContent = text;
    syncBox.dataset.state = sync.state;
  }

  function showNotice(prev) {
    const commit = model.repo.commit;
    const p = model.current.phase;
    const w = model.current.wave;
    const where = `${p.id}${w ? ` · Wave ${w.id}` : ""}`;
    noticeText.textContent =
      commit && commit !== prev.commit
        ? `New commit ${commit} recorded · now ${where}`
        : `progress.json updated · now ${where}`;
    notice.hidden = false;
  }
  document.getElementById("notice-dismiss").addEventListener("click", () => {
    notice.hidden = true;
  });

  function schedule() {
    clearTimeout(sync.timer);
    sync.timer = setTimeout(() => {
      if (document.hidden) return;
      pull();
    }, SYNC_MS);
  }

  // Background polls stay quiet; only a manual refresh shows "Syncing…".
  function pull(manual) {
    if (!live || sync.inflight) return;
    sync.inflight = true;
    if (manual === true || !sync.at) sync.state = "syncing";
    refresh.disabled = true;
    tick();
    fetch("progress.json", { cache: "no-store" })
      .then((res) => {
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        return res.json();
      })
      .then((fresh) => {
        if (fresh === null || typeof fresh !== "object" || Array.isArray(fresh))
          throw new Error("progress.json is not an object");
        sync.at = Date.now();
        sync.state = "live";
        const text = JSON.stringify(fresh);
        if (text === rawText) return;
        const prev = { commit: model.repo.commit, updatedAt: model.updatedAt };
        raw = fresh;
        rawText = text;
        model = Model.normalize(raw);
        if (!model.phases.some((p) => p.id === state.focus)) state.focus = model.current.phase.id;
        paint();
        if (prev.commit !== model.repo.commit || prev.updatedAt !== model.updatedAt)
          showNotice(prev);
      })
      .catch(() => {
        // Offline, blocked or a bad deploy: keep what is on screen and say so in the topbar.
        sync.state = "error";
      })
      .then(() => {
        sync.inflight = false;
        refresh.disabled = false;
        tick();
        schedule();
      });
  }

  if (live) {
    refresh.hidden = false;
    refresh.addEventListener("click", () => pull(true));
    document.addEventListener("visibilitychange", () => {
      if (!document.hidden && (!sync.at || Date.now() - sync.at >= SYNC_MS)) pull();
    });
    pull();
  }
  tick();
  setInterval(tick, TICK_MS);

  requestAnimationFrame(() => requestAnimationFrame(() => html.classList.add("is-ready")));
})();
