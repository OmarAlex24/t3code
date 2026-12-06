// Browser entry. The page is prerendered by build.mjs; this re-renders regions on interaction
// and, when served over HTTP, swaps in a fresher progress.json if one was deployed.
(function () {
  "use strict";

  const Model = window.T3RustModel;
  const Render = window.T3RustRender;
  const html = document.documentElement;
  const meta = { sourcePath: html.dataset.source || "progress.json" };
  const THEME_KEY = "t3-rust-theme";

  let raw = {};
  try {
    raw = JSON.parse(document.getElementById("progress-data").textContent);
  } catch (_) {
    raw = {};
  }
  let model = Model.normalize(raw);
  let state = Render.initialState(model);

  const regionEls = {};
  document.querySelectorAll("[data-region]").forEach((el) => {
    regionEls[el.dataset.region] = el;
  });

  const FOCUS_REGIONS = ["readout", "rule", "milestones", "map-wide", "map-narrow"];
  const FILTER_REGIONS = ["filters", "explorer"];

  function paint(names) {
    const active = document.activeElement;
    const key =
      active && active.dataset && active.dataset.action
        ? `[data-action="${active.dataset.action}"][data-${active.dataset.phase ? "phase" : "value"}="${active.dataset.phase || active.dataset.value}"]`
        : null;
    const out = Render.regions(model, state, meta);
    (names || Object.keys(out)).forEach((name) => {
      if (regionEls[name]) regionEls[name].innerHTML = out[name];
    });
    if (key && !document.body.contains(active)) {
      const next = Array.from(document.querySelectorAll(key)).find(
        (el) => el.getClientRects().length,
      );
      if (next) next.focus({ preventScroll: true });
    }
  }

  function act(el) {
    const action = el.dataset.action;
    if (action === "focus") {
      if (state.focus === el.dataset.phase) return;
      state.focus = el.dataset.phase;
      paint(FOCUS_REGIONS);
    } else if (action === "filter-phase") {
      state.phase = el.dataset.value;
      paint(FILTER_REGIONS);
    } else if (action === "filter-status") {
      state.status = el.dataset.value;
      paint(FILTER_REGIONS);
    } else if (action === "clear-filters") {
      state.phase = "all";
      state.status = "all";
      paint(FILTER_REGIONS);
      const first = document.querySelector('[data-action="filter-phase"]');
      if (first) first.focus({ preventScroll: true });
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
    if (themeColor) themeColor.content = theme === "dark" ? "#0c0d0e" : "#eef0f2";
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

  requestAnimationFrame(() => requestAnimationFrame(() => html.classList.add("is-ready")));

  // file:// cannot fetch; the embedded copy is already the build's data.
  if (location.protocol === "http:" || location.protocol === "https:") {
    fetch("progress.json", { cache: "no-store" })
      .then((res) => (res.ok ? res.json() : null))
      .then((fresh) => {
        if (!fresh || JSON.stringify(fresh) === JSON.stringify(raw)) return;
        raw = fresh;
        model = Model.normalize(raw);
        if (!model.phases.some((p) => p.id === state.focus)) state.focus = model.current.phase.id;
        paint();
      })
      .catch(() => {
        // Offline or blocked: keep the embedded snapshot that is already on screen.
      });
  }
})();
