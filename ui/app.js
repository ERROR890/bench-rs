/* Meridian frontend. Bridges to bench_core.py through pywebview js_api. */
(() => {
  "use strict";

  const VIEWS = {
    benchmarks: { title: "Benchmarks", subtitle: "" },
    builds: { title: "Builds", subtitle: "Builds, sources and local executables" },
    freecam: { title: "Freecam", subtitle: "One camera flight, the same for every build" },
    results: { title: "Results", subtitle: "Every run, two runs side by side, and the ranking" },
    gates: { title: "Gates & Logs", subtitle: "Gate checks and failed runs" },
    settings: { title: "Settings", subtitle: "Paths, defaults and appearance" },
  };

  let state = null;
  let current = "benchmarks";
  let selectedQueue = new Set();
  let selectedBuildSlug = null;
  let selectedPass = "All Passes";
  let passFilterRunId = null;
  let selectedRunId = null; // null keeps every run row closed
  let resultsTab = null; // "freecam" or "savegame"; follows the active kit until a tab is clicked
  let lastKitKeyForTab = null;
  let resultsMode = "runs"; // "runs", "compare" or "ranking"
  let resultsFilter = { text: "", console: "", failed: false };
  let comparePicks = { freecam: { a: null, b: null }, savegame: { a: null, b: null } }; // ids; null picks a fitting run
  let rankSort = { key: "avgFps", dir: "desc" };
  let completedZip = "";
  let completedFlight = false;
  let renderedView = null;
  let settingsDraft = {};
  let toastTimer = null;
  let liveLogLines = [];
  let benchNotice = "";
  let tauriEventsWired = false;
  let freecam = null; // last freecam_state answer
  let freecamNotice = ""; // why the last flight did not start or finish
  let freecamForm = { slug: "", consoles: "series-s", cap: "240", skipWarmup: false, repeats: "1", waitIdle: false };
  let recorder = { phase: "", text: "", error: "", seconds: 0 }; // what the route recorder said last; no phase: it is closed
  let routeName = ""; // the name for the next recorded route, as typed
  let updateState = { checked: false, available: false, version: "", notes: "", status: "Not checked yet.", busy: false, error: "" };

  let lastFailure = null; // the last failed run: reason, build, scene, kit, its log and the banner text
  let runScene = ""; // the pass that runs now
  let pcSpec = {}; // this PC's hardware, once Windows has answered
  const reportLog = []; // more lines than the console shows, for "Report Issue"

  function pushLiveLog(text) {
    const now = new Date();
    const stamp = [now.getHours(), now.getMinutes(), now.getSeconds()].map((n) => String(n).padStart(2, "0")).join(":");
    liveLogLines.push(`[${stamp}] ${String(text)}`);
    if (liveLogLines.length > 500) liveLogLines.splice(0, liveLogLines.length - 500);
    reportLog.push(liveLogLines[liveLogLines.length - 1]);
    if (reportLog.length > 5000) reportLog.splice(0, reportLog.length - 5000);
    const el = $("#liveConsole");
    if (el) {
      el.textContent = liveLogLines.join("\n");
      el.scrollTop = el.scrollHeight;
    }
  }

  function wireTauriEvents() {
    if (tauriEventsWired || !isTauri()) return;
    tauriEventsWired = true;
    const ev = window.__TAURI__ && window.__TAURI__.event;
    if (!ev || typeof ev.listen !== "function") return;
    try {
      ev.listen("run:log", (event) => {
        const payload = event.payload || {};
        const prefix = payload.stream === "stderr" ? "[stderr] " : "";
        const line = String(payload.line ?? "");
        pushLiveLog(prefix + line);
        // The kit's own pre-flight prints its STOP block to the console before
        // it exits, so the queue row never becomes a failed run. Surface the same yellow
        // banner with the Fix Permissions (Admin) button for those blocks too.
        if (/STOP:/i.test(line) && (PERM_BLOCK_RE.test(line) || /no frame times/i.test(line))) {
          benchNotice = line;
          renderAll();
        }
      });
      ev.listen("run:status", (event) => {
        const payload = event.payload || {};
        pushLiveLog("[run:status] " + JSON.stringify(payload));
        pollLive();
        if (payload.state === "ELEVATED_HANDOFF") {
          const liveState = $("#liveState");
          if (liveState) liveState.textContent = "ELEVATED_HANDOFF";
          toast(payload.message || "Elevated window opened; waiting for the elevated run.");
        }
        if (payload.state === "FINISHED") noteRunEnd(payload);
        if (["FINISHED", "ELEVATED_HANDOFF", "BUILD_FINISHED"].includes(payload.state)) {
          setTimeout(() => refreshState(), 250);
        }
      });
      ev.listen("run:telemetry", (event) => {
        const payload = event.payload || {};
        if (payload.scene) runScene = payload.scene;
        const fpsEl = $("#liveFps");
        if (fpsEl && payload.fps) fpsEl.textContent = `Live FPS: ${payload.fps}`;
        const vramEl = $("#liveVram");
        if (vramEl && payload.vram) vramEl.textContent = `VRAM: ${payload.vram}`;
        const frameEl = $("#liveFrametime");
        if (frameEl && payload.frametime) frameEl.textContent = `Frame: ${payload.frametime}`;
        const drawsEl = $("#liveDraws");
        if (drawsEl && payload.draws) drawsEl.textContent = `Draws: ${payload.draws}`;
        const passEl = $("#livePass");
        if (passEl && payload.scene) {
          passEl.textContent = `Scene: ${payload.scene}${payload.retry ? ` (${payload.retry})` : ""}`;
        }
      });
      ev.listen("recorder:state", async (event) => {
        const said = event.payload || {};
        if (said.phase === "closed") {
          recorder = { phase: "", text: said.ok ? "The recorder is closed." : "", error: said.ok ? "" : said.error || "The recorder did not finish.", seconds: 0 };
          await refreshState();
          await loadFreecam();
          return;
        }
        recorder = { phase: said.phase || recorder.phase, text: said.text || "", error: said.error || "", seconds: said.seconds ?? recorder.seconds };
        updateRecorder();
        if (said.phase === "saved" && said.file) {
          routeName = "";
          await call("set_freecam_route", said.file);
          await loadFreecam();
        }
      });
      ev.listen("run:completed", async (event) => {
        const payload = event.payload || {};
        pushLiveLog("[run:completed] " + JSON.stringify(payload));
        await refreshState();
        if (payload.freecam) {
          freecamNotice = payload.ok ? "" : payload.reason || "The freecam flight did not finish.";
          await loadFreecam();
          const zips = (payload.zips || []).map((zip) => ` Results ZIP: ${cleanPath(zip)}`).join("");
          toast(`${payload.ok ? "Freecam flight complete." : payload.reason || "The freecam flight did not finish."}${zips}`);
          if (payload.zips?.length) showRunCard(payload.zips[payload.zips.length - 1], payload);
          return;
        }
        if (payload.ok) {
          if (payload.zip) showRunCard(payload.zip);
          const liveReceipt = state.latestGateReceipt || {};
          const gateOverall = String(liveReceipt.overall || "").toUpperCase();
          const warningRun = gateOverall === "REJECT" || gateOverall === "HOLD" || liveReceipt.consoleValuesHeld === false;
          toast(warningRun ? "Run completed with warnings - results ZIP saved" : "Run completed: results updated");
        } else if (payload.cancelled) {
          toast("Run cancelled: failed run logged");
        } else {
          toast(payload.reason || "Run completed with issues - check the console/logs");
        }
      });
    } catch (_) {}
  }

  // Keeps what a report needs of a failed run, because a queue goes on and its log scrolls away.
  function noteRunEnd(payload) {
    const scene = runScene;
    runScene = "";
    if (payload.status === "completed") lastFailure = null;
    if (payload.status !== "error") return;
    const reason = payload.detail || `Exit ${payload.code ?? "unknown"}`;
    const freecamRun = payload.label === "Freecam";
    lastFailure = {
      reason,
      scene,
      build: payload.build || (freecamRun ? freecamForm.slug : ""),
      kit: freecamRun ? "" : payload.label || "",
      log: reportLog.slice(),
      notice: `Run failed: ${reason}`,
    };
    // A STOP message is already in the banner and says more.
    if (!freecamRun && !benchNotice) showBenchNotice(lastFailure.notice);
  }

  // Opens a pre-filled GitHub issue in the browser and puts the full log on the clipboard.
  async function reportIssue(btn) {
    if (btn.disabled) return;
    if (!isTauri()) { toast("Meridian bridge is not ready"); return; }
    btn.disabled = true;
    try {
      const { notice, ...report } = lastFailure || { kit: state?.project?.testKit || "", log: reportLog };
      const issue = await tauriInvoke("prepare_issue_report", { report });
      // Copy first: the page loses the focus, and with it the clipboard, when the browser opens.
      const copied = Boolean(issue.log) && await copyText(issue.log);
      await tauriInvoke("open_issue_page", { url: issue.url });
      if (copied) toast(issue.shortened ? "Full log copied. Paste it into the GitHub issue, only its end fits there." : "GitHub opened. The log is also on your clipboard.");
      else toast(issue.log ? "GitHub opened, but the log could not be copied." : "GitHub opened in your browser.");
    } catch (err) {
      toast(String(err && err.message ? err.message : err));
    } finally {
      btn.disabled = false;
    }
  }

  async function copyText(text) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch (_) {
      const area = document.createElement("textarea");
      area.value = text;
      area.style.position = "fixed";
      area.style.opacity = "0";
      document.body.appendChild(area);
      area.select();
      try { return document.execCommand("copy"); } catch (_) { return false; } finally { area.remove(); }
    }
  }

  const KIT_FREECAM_LABEL = "Freecam (Default)";
  const KIT_ACTIVITY_LABEL = "Activity Kit";
  const KIT_DEFAULT_OPTIONS = [KIT_FREECAM_LABEL, KIT_ACTIVITY_LABEL];
  const SCRIPTED_INPUT_NOTE = "Scripted input can get stuck on scenery or in a scene. Watch the first run of a build.";

  // "freecam", or "activity-kit" for every other name: older versions said "Standard Kit", "Alternate Kit", "kit3" and more.
  function kitKeyFor(label, key) {
    return /^\s*freecam/i.test(String(key || label || "")) ? "freecam" : "activity-kit";
  }

  function kitOptionsFor(project) {
    const raw = project && Array.isArray(project.testKitOptions) ? project.testKitOptions : [];
    const options = raw.filter((label) => typeof label === "string" && label.trim());
    return options.length ? options : KIT_DEFAULT_OPTIONS.slice();
  }

  function activeKitKey() {
    const project = (state && state.project) || {};
    return kitKeyFor(project.testKit, project.testKitKey);
  }

  function displayKitName(value) {
    const text = String(value || "").trim();
    if (/freecam/i.test(text)) return KIT_FREECAM_LABEL;
    return !text || /fairkit|save-?game|(standard|alternate|activity).?kit|kit\s*[34]/i.test(text) ? KIT_ACTIVITY_LABEL : text;
  }

  let appliedThemeVars = [];

  function applyBackgroundAppearance(selectedTheme) {
    const settings = (state && state.settings) || {};
    const rawDim = Number(settings.background_dim);
    const rawBlur = Number(settings.background_blur);
    const dim = Number.isFinite(rawDim) ? rawDim : 0.90;
    const blur = Number.isFinite(rawBlur) ? rawBlur : 0;
    document.documentElement.style.setProperty("--bg-dim", String(dim));
    document.documentElement.style.setProperty("--bg-blur", `${blur}px`);
    const layer = $("#bg-layer");
    if (!layer) return;
    const override = settings.background_image_data || settings.background_image || "";
    const themeImage = (selectedTheme && selectedTheme.backgroundImageData) ? selectedTheme.backgroundImageData : "";
    const image = override || themeImage;
    layer.style.backgroundImage = image ? `url("${String(image).replace(/"/g, "%22")}")` : "none";
  }

  function applyTheme(themeOrName) {
    const themes = (state && Array.isArray(state.themes)) ? state.themes : [];
    const selected = (typeof themeOrName === "object" && themeOrName) ? themeOrName
      : themes.find((t) => t.id === themeOrName || t.name === themeOrName);
    appliedThemeVars.forEach((key) => document.documentElement.style.removeProperty(key));
    appliedThemeVars = [];
    const mode = selected && selected.mode === "light" ? "light" : "dark";
    document.documentElement.dataset.mode = mode;
    try {
      const bgBase = selected && selected.vars && typeof selected.vars["--bg-base"] === "string"
        ? selected.vars["--bg-base"] : "";
      window.localStorage.setItem("meridian_boot_theme", JSON.stringify({ mode, bgBase }));
    } catch (_) {}
    if (selected && selected.vars && typeof selected.vars === "object") {
      Object.entries(selected.vars).forEach(([key, value]) => {
        if (!/^--[A-Za-z0-9_-]+$/.test(key)) return;
        document.documentElement.style.setProperty(key, String(value));
        appliedThemeVars.push(key);
      });
      document.body.dataset.theme = selected.name || selected.id || "Dora";
      document.body.dataset.themeId = selected.id || "";
      applyBackgroundAppearance(selected);
      return;
    }
    const fallback = typeof themeOrName === "string" ? themeOrName : "Dora";
    document.body.dataset.theme = fallback;
    document.body.dataset.themeId = fallback.toLowerCase().replace(/\s+/g, "-");
    applyBackgroundAppearance(null);
  }

  const $ = (sel, root = document) => root.querySelector(sel);
  const $$ = (sel, root = document) => Array.from(root.querySelectorAll(sel));
  const esc = (value) => String(value ?? "")
    .replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;").replace(/'/g, "&#39;");

  function isTauri() {
    return !!(window.__TAURI__ && window.__TAURI__.core && window.__TAURI__.core.invoke);
  }

  async function tauriInvoke(cmd, args = {}) {
    return await window.__TAURI__.core.invoke(cmd, args);
  }

  function tauriBridge() {
    return {
      get_state: async () => await tauriInvoke("load_project_state"),
      set_test_kit: async (label) => await tauriInvoke("save_project_settings", { payload: { test_kit: label } }),
      open_build_folder: async (slug) => await tauriInvoke("open_build_folder", { slug }),
      open_elevated_logs_folder: async () => await tauriInvoke("open_elevated_logs_folder"),
      repair_results_permissions: async (paths) => await tauriInvoke("repair_results_permissions", {
        paths: Array.isArray(paths) && paths.length ? paths.map(String) : null,
      }),
      open_kit_zips_folder: async () => await tauriInvoke("open_kit_zips_folder"),
      open_kit_folder: async () => await tauriInvoke("open_folder", {
        path: state?.settings?.kitRoot || state?.project?.root || "",
      }),
      open_folder: async (path) => await tauriInvoke("open_folder", { path }),
      freecam_state: async () => await tauriInvoke("freecam_state"),
      set_freecam_route: async (route) => await tauriInvoke("set_freecam_route", { route }),
      delete_route: async (file) => await tauriInvoke("delete_route", { file }),
      start_recorder: async (form) => await tauriInvoke("start_recorder", {
        slug: form.slug, console: form.consoles === "both" ? "series-s" : form.consoles, fpsCap: Number(form.cap),
      }),
      tell_recorder: async (what, name = "") => await tauriInvoke("tell_recorder", { what, name }),
      start_freecam: async (form) => await tauriInvoke("start_freecam", {
        slug: form.slug, consoles: form.consoles, fpsCap: Number(form.cap), skipWarmup: form.skipWarmup,
        repeats: Number(form.repeats), waitIdle: form.waitIdle,
      }),
      open_failed_folder: async (name) => {
        const row = (state?.failedRuns || []).find((r) => r.name === name);
        return await tauriInvoke("open_folder", { path: row?.path || "" });
      },
      queue_action: async (action, ids = []) => {
        ids = (ids || []).filter(Boolean);
        let res;
        if (action === "up" || action === "down") {
          res = await tauriInvoke("reorder_queue", { ids, offset: action === "up" ? -1 : 1 });
        } else if (action === "pause") {
          res = await tauriInvoke("pause_resume_queue", { ids });
        } else if (action === "remove") {
          if (!ids.length) return { ok: false, message: "Select a queued item first." };
          for (const id of ids) await tauriInvoke("remove_queue_item", { id });
          res = { ok: true, message: "Queue item removed" };
        } else if (action === "run_selected") {
          const item = (state?.queue || []).find((q) => ids.includes(q.id));
          if (!item) return { ok: false, message: "Select a queued item first." };
          res = await tauriInvoke("run_selected_build", { slug: item.id || item.slug });
        } else if (action === "run_queue") {
          res = await tauriInvoke("run_queue");
        } else {
          res = { ok: false, message: "Unknown queue action: " + action };
        }
        if (res && res.ok && !res.state) {
          try { res.state = await tauriInvoke("load_project_state"); } catch (_) {}
        }
        return res;
      },
      add_builds: async (text) => await tauriInvoke("add_builds_batch", { text }),
      allow_without_admin: async () => await tauriInvoke("allow_without_admin"),
      // Wrapped: call() takes an answer with a "state" of its own for the state of the whole app.
      nvidia_heap_state: async (slug) => ({ heap: await tauriInvoke("nvidia_heap_state", { slug }) }),
      save_build_settings: async (slug, payload) => await tauriInvoke("save_build_settings", { slug, payload }),
      enqueue_build: async (slug) => await tauriInvoke("enqueue_build", { slug }),
      build_build: async (slug) => {
        const res = await tauriInvoke("build_selected_build", { slug });
        if (res && res.ok) {
          try { res.state = await tauriInvoke("load_project_state"); } catch (_) {}
        }
        return res;
      },
      clean_shader_caches: async (oldOnly, dryRun) => await tauriInvoke("clean_shader_caches", { oldOnly, dryRun }),
      delete_build: async (slug) => {
        const res = await tauriInvoke("delete_build", { slug });
        if (res && res.ok) {
          try { res.state = await tauriInvoke("load_project_state"); } catch (_) {}
        }
        return res;
      },
      import_local_build: async (folder = false) => {
        const path = window.prompt(folder ? "Local build folder path" : "Local .exe path", "");
        if (!path) return { ok: false, message: "No path entered." };
        const res = await tauriInvoke("import_local_build", { path: path.trim() });
        if (res && res.ok) {
          try { res.state = await tauriInvoke("load_project_state"); } catch (_) {}
        }
        return res;
      },
      add_kit: async () => {
        const path = window.prompt("Kit folder path", "");
        if (!path) return { ok: false, message: "No folder entered." };
        const res = await tauriInvoke("add_kit", { path: path.trim() });
        if (res && res.ok) {
          try { res.state = await tauriInvoke("load_project_state"); } catch (_) {}
        }
        return res;
      },
      remove_kit: async () => {
        const res = await tauriInvoke("remove_kit");
        if (res && res.ok) {
          try { res.state = await tauriInvoke("load_project_state"); } catch (_) {}
        }
        return res;
      },
      save_settings: async (payload) => await tauriInvoke("save_project_settings", { payload }),
      reuse_saved_paths: async () => await tauriInvoke("reuse_saved_paths"),
      get_telemetry_enabled: async () => await tauriInvoke("get_telemetry_enabled"),
      set_telemetry_enabled: async (enabled) => await tauriInvoke("set_telemetry_enabled", { enabled: !!enabled }),
      set_mcp_flights: async (enabled) => await tauriInvoke("set_mcp_flights", { enabled: !!enabled }),
      set_beta_updates: async (enabled) => await tauriInvoke("set_beta_updates", { enabled: !!enabled }),
      run_build: async (slug) => {
        const res = await tauriInvoke("run_selected_build", { slug: slug || null });
        if (res && res.ok) {
          try { res.state = await tauriInvoke("load_project_state"); } catch (_) {}
        }
        return res;
      },
      run_selected_build: async (slug) => {
        let target = slug || null;
        if (!target) {
          const first = (state?.queue || [])[0];
          target = first ? first.slug : null;
        }
        if (!target) return { ok: false, message: "No queued build selected." };
        const res = await tauriInvoke("run_selected_build", { slug: target });
        if (res && res.ok) {
          try { res.state = await tauriInvoke("load_project_state"); } catch (_) {}
        }
        return res;
      },
      abort_run: async () => await tauriInvoke("abort_active_run"),
      live_status: async () => await tauriInvoke("get_live_status"),
      export_results_png: async (path = "") => await tauriInvoke("export_results_png", { path: path || null }),
      zip_flight: async (dir) => await tauriInvoke("zip_flight", { dir }),
      open_result_zip: async (path) => await tauriInvoke("open_result_zip", { path }),
      open_result_zip_folder: async (path) => await tauriInvoke("open_result_zip_folder", { path }),
      set_background_image: async (path) => await tauriInvoke("set_background_image", { path }),
      clear_background_image: async () => await tauriInvoke("clear_background_image"),
      open_themes_folder: async () => await tauriInvoke("open_themes_folder"),
      check_for_app_update: async () => await tauriInvoke("check_for_app_update"),
      install_app_update: async () => await tauriInvoke("install_app_update"),
    };
  }

  function api() {
    if (isTauri()) return tauriBridge();
    return (window.pywebview && window.pywebview.api) ? window.pywebview.api : null;
  }

  function toast(message) {
    const el = $("#toast");
    if (!el) return;
    el.textContent = String(message || "");
    el.classList.remove("hidden");
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => el.classList.add("hidden"), 3200);
  }

  function badgeClass(value) {
    const v = String(value ?? "").toUpperCase();
    if (v === "PASS" || v === "TRUE" || v === "COMPLETED" || v === "YES") return "pass";
    if (v === "HOLD" || v === "PAUSED" || v === "QUEUED") return "hold";
    if (v === "MANUAL") return "manual";
    if (v === "FAIL" || v === "FALSE" || v === "REJECT" || v === "CANCELLED" || v === "CRASHED" || v === "ERROR") return "fail";
    return "";
  }

  // The gates of docs/INTEGRITY.md, with the name that a receipt has for each. No receipt checks G0.
  const GATES = [
    ["G0", "G0", "Provenance & Compliance"], ["G1", "G1", "Pipelines"], ["G2", "G2", "RT Geometry"], ["G3", "G3", "Present Sync"],
    ["G4", "G4", "Loops & Mesh"], ["G5", "Item5", "FG & Counters"], ["G6", "Parity", "Default Config & Parity"],
  ];
  /** The rubric's name of a gate from a receipt: "Item5" and "Item 5" are G5, "Parity" is G6. */
  function gateId(key) {
    const k = String(key ?? "").replace(/\s+/g, "");
    return (GATES.find((gate) => gate[1] === k) || [k])[0];
  }
  const MANUAL_GATE_NOTE = "Static code-audit gates are verified manually; missing runtime counters do not fail a build.";
  function gateIsManual(key, status) {
    const k = String(key ?? "").replace(/\s+/g, "").toUpperCase();
    const s = String(status ?? "").toUpperCase();
    return s === "HOLD" && (k === "G2" || k === "G4" || k === "ITEM5");
  }
  function displayGateStatus(key, status) {
    return gateIsManual(key, status) ? "MANUAL" : String(status ?? "-").toUpperCase();
  }
  function gateTooltip(key, rawStatus) {
    if (gateIsManual(key, rawStatus)) return MANUAL_GATE_NOTE;
    const k = String(key ?? "").replace(/\s+/g, "").toUpperCase();
    if (k === "G3" && String(rawStatus ?? "").toUpperCase() === "HOLD") {
      return "PresentMon/ETW frames were skipped or unavailable; Present Sync is flagged HOLD.";
    }
    return "";
  }

  const OUTCOME_CLASS = { ok: "pass", warnings: "hold", busy: "hold", marked: "hold", watchdog: "watchdog", no_frames: "noframes", cancelled: "cancelled", failed: "fail", unknown: "unknown" };
  const OUTCOME_LABEL = { ok: "Completed", warnings: "Completed, check failed", busy: "Completed, PC was busy", marked: "Completed, not comparable", watchdog: "Watchdog Stop", no_frames: "No Frame Data / ETW Lost", cancelled: "Cancelled", failed: "Failed", unknown: "Unknown" };

  function outcomeInfo(item) {
    const out = item && typeof item.outcome === "object" && item.outcome ? item.outcome : null;
    if (!out) return null;
    const rawCode = String(out.code || "").trim().toLowerCase();
    const code = Object.prototype.hasOwnProperty.call(OUTCOME_CLASS, rawCode) ? rawCode : "unknown";
    const label = String(out.label || OUTCOME_LABEL[code] || OUTCOME_LABEL.unknown);
    const reason = String(out.reason || "").trim();
    return { code, label, reason, cls: OUTCOME_CLASS[code] };
  }

  function outcomePill(item, fallbackText, fallbackClass) {
    const out = outcomeInfo(item);
    if (out) return pill(out.label, out.cls, out.reason);
    const label = fallbackText || (item && item.status) || "-";
    return pill(label, fallbackClass || badgeClass(label));
  }

  function outcomeReasonHtml(item) {
    const out = outcomeInfo(item);
    if (!out || !out.reason) return "";
    return `<div class="outcome-reason"><span class="k">Reason:</span> ${esc(out.reason)}</div>`;
  }

  function pill(text, cls = "", title = "") {
    const extra = cls || badgeClass(text);
    const titleAttr = title ? ` title="${esc(title)}"` : "";
    return `<span class="pill ${extra}"${titleAttr}>${esc(text ?? "-")}</span>`;
  }

  function selectHtml(id, options, value, className = "") {
    return `<div class="select-wrap ${className}">
      <select id="${id}">${options.map((opt) => {
        const label = typeof opt === "string" ? opt : opt.label;
        const val = typeof opt === "string" ? opt : opt.value;
        const optTitle = typeof opt === "object" && opt && opt.title ? ` title="${esc(opt.title)}"` : "";
        return `<option value="${esc(val)}"${optTitle} ${String(val) === String(value) ? "selected" : ""}>${esc(label)}</option>`;
      }).join("")}</select>
      <svg class="chevron" viewBox="0 0 24 24" aria-hidden="true"><path d="m7 9 5 5 5-5" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>
    </div>`;
  }

  async function call(method, ...args) {
    const bridge = api();
    if (!bridge || typeof bridge[method] !== "function") {
      toast("Meridian bridge is not ready");
      return null;
    }
    try {
      const result = await bridge[method](...args);
      if (result && result.ok === false) {
        const message = result.message || "Action failed";
        toast(message);
        if (current === "benchmarks" || PERM_BLOCK_RE.test(message)) showBenchNotice(message);
        return result;
      }
      if (result && result.state) {
        state = result.state;
        renderAll();
      } else if (result && result.ok && result.message) {
        state = await bridge.get_state();
        renderAll();
      }
      if (result && result.message && result.ok !== false) toast(result.message);
      return result;
    } catch (err) {
      const message = String(err && err.message ? err.message : err);
      toast(message);
      if (PERM_BLOCK_RE.test(message)) showBenchNotice(message);
      return null;
    }
  }

  // A write-permission block: the Rust pre-flight ("Access is denied. (os error 5)") or
  // the kit script's own STOP ("the bench cannot write to ..."). Both get the banner
  // button, since the elevated reset is the fix for both.
  const PERM_BLOCK_RE = /access is denied|os error 5|cannot write/i;

  // Pulls the blocked folder paths back out of a STOP message so the repair targets the
  // exact folders named in the error instead of guessing kit roots. Matches both message
  // shapes: "STOP: cannot write to <path> (needed for ..." (Rust and kit script).
  function blockedPathsFromText(text) {
    const paths = [];
    if (!text) return paths;
    const re = /cannot write to (.+?) \(needed for /g;
    let match;
    while ((match = re.exec(String(text))) !== null) {
      const path = match[1].trim();
      if (path && !paths.includes(path)) paths.push(path);
    }
    return paths;
  }

  // The banner and the failed-run rows share this button; the blocked paths travel in a
  // data attribute so the elevated reset repairs exactly what the message names.
  function permFixButtonHtml(text) {
    const paths = blockedPathsFromText(text);
    if (paths.some((path) => /^[a-z]:[\\/]*$/i.test(path))) return ""; // never offer it for a whole drive
    const data = paths.length ? ` data-fix-perms-paths="${esc(JSON.stringify(paths))}"` : "";
    return `<button class="btn btn-sm btn-primary" data-fix-perms="1"${data}>Fix Permissions (Admin)</button>`;
  }

  // The text of the yellow banner, with the repair button when the message is about access and the
  // report button when a run failed.
  function noticeHtml(text) {
    const denied = Boolean(text) && PERM_BLOCK_RE.test(text);
    const report = denied || /\bSTOP:/.test(text) || (text && text === lastFailure?.notice)
      ? ' <button class="btn btn-sm" data-report-issue="1">Report Issue</button>' : "";
    const admin = /Allow without admin/.test(text) ? ` ${ALLOW_BUTTON}` : "";
    return `${esc(text)}${denied ? ` ${permFixButtonHtml(text)}` : ""}${admin}${report}`;
  }

  const ALLOW_BUTTON = '<button class="btn btn-sm" data-allow-no-admin="1">Allow without admin</button>';
  let allowNotice = ""; // what the button did, until Meridian is closed

  async function allowWithoutAdmin(btn) {
    if (!window.confirm("Meridian adds your Windows account to the Windows group \"Performance Log Users\". Every program you start can then record performance data of this PC without administrator rights.\n\nWindows asks for administrator approval once. Sign out of Windows and back in afterwards.")) return;
    btn.disabled = true;
    const result = await call("allow_without_admin");
    btn.disabled = false;
    if (!result || !result.ok) return;
    allowNotice = benchNotice = result.message;
    renderAll();
  }

  // Runs the elevated permission reset for kit folders a non-elevated run cannot write
  // to, then refreshes the state so the repaired rows and their errors re-render.
  async function fixPermissions(btn) {
    if (btn.disabled) return;
    const label = btn.textContent;
    btn.disabled = true;
    btn.textContent = "Fixing...";
    try {
      const bridge = api();
      if (!bridge || typeof bridge.repair_results_permissions !== "function") {
        toast("Meridian bridge is not ready");
        return;
      }
      let paths = [];
      try { paths = JSON.parse(btn.dataset.fixPermsPaths || "[]") || []; } catch { paths = []; }
      const res = await bridge.repair_results_permissions(paths);
      const message = res && res.message ? res.message : "Permission reset finished";
      if (res && res.ok) {
        // Inline status: the yellow banner swaps to the repair result, and Run Selected
        // can be clicked again right away.
        benchNotice = message;
        renderAll();
      }
      toast(message);
      state = await bridge.get_state();
      renderAll();
    } catch (err) {
      toast(String(err && err.message ? err.message : err));
    } finally {
      btn.disabled = false;
      btn.textContent = label;
    }
  }

  // The button appears in several rendered views (queue rows, inline notices), so the
  // click is delegated once at document level instead of wired per render.
  document.addEventListener("click", (ev) => {
    const btn = ev.target.closest("[data-fix-perms]");
    if (btn) fixPermissions(btn);
    const allow = ev.target.closest("[data-allow-no-admin]");
    if (allow) allowWithoutAdmin(allow);
    const report = ev.target.closest("[data-report-issue]");
    if (report) reportIssue(report);
  });

  function setStatus(text) {
    const el = $("#sidebarStatus");
    if (el) el.textContent = text || "Ready";
  }

  function updateNav() {
    $$("#nav .nav-item").forEach((btn) => btn.classList.toggle("active", btn.dataset.view === current));
  }

  function updateTopbar() {
    const meta = VIEWS[current] || VIEWS.benchmarks;
    $("#pageTitle").textContent = meta.title;
    $("#pageSubtitle").textContent = meta.subtitle;
    const pill = $("#projectPill");
    if (pill) pill.textContent = displayKitName(state?.project?.testKit || state?.project?.name);
  }

  function renderAll() {
    updateNav();
    updateTopbar();
    if (!state) return;
    applyTheme(state.settings?.theme || (state.themes && state.themes[0] && state.themes[0].id) || "Dora");
    const project = state.project || {};
    const kitOptions = kitOptionsFor(project);
    const selectedKit = project.testKit || kitOptions[0];
    $("#sidebarKit").innerHTML = kitOptions.map((label) =>
      `<option value="${esc(label)}"${kitKeyFor(label) !== "freecam" ? ` title="${esc(SCRIPTED_INPUT_NOTE)}"` : ""} ${label === selectedKit ? "selected" : ""}>${esc(label)}</option>`).join("");
    const sidebarNote = $("#sidebarKitNote");
    if (sidebarNote) {
      sidebarNote.textContent = SCRIPTED_INPUT_NOTE;
      sidebarNote.classList.toggle("hidden", kitKeyFor(selectedKit) === "freecam");
    }
    $("#sidebarRemoveKit").disabled = false;
    $("#sidebarStatus").textContent = state.status || "Ready";
    $("#appVersion").textContent = state.version ? `v${state.version}` : "";
    renderView();
  }

  // ------------------------------------------------------------------ views
  const buildHasExe = (card) => Boolean(
    card && card.status !== "NOT_BUILT" && card.installed !== false &&
    card.path && card.path !== "not built yet" && card.path !== "not installed");

  function buildStatusFor(card) {
    if (card && card.blocked) return "Blocked · unsafe";
    if (!buildHasExe(card)) return card.queued ? "Queued" : "Not Built";
    if (card.local) return "Local";
    if (card.statusClass === "installed" || card.installed) return "Installed";
    return card.queued ? "Queued" : "Not Built";
  }

  function buildDotClassFor(card) {
    const st = buildStatusFor(card);
    return st === "Blocked · unsafe" ? "blocked" : st === "Installed" ? "installed" : st === "Local" ? "local" : st === "Queued" ? "queued" : "missing";
  }

  function showBenchNotice(message) {
    benchNotice = message || "";
    const el = $("#benchInlineNotice");
    if (el) {
      el.innerHTML = noticeHtml(benchNotice);
      el.classList.toggle("hidden", !benchNotice);
    }
  }

  function hardwareSpec() {
    if (Object.keys(pcSpec).length) return pcSpec;
    const results = (state && state.results) || {};
    const direct = results.screen && results.screen.systemSpecification;
    if (direct && Object.keys(direct).length) return direct;
    const runs = Array.isArray(results.runs) ? results.runs : [];
    for (const run of runs) {
      const spec = run && run.screen && run.screen.systemSpecification;
      if (spec && Object.keys(spec).length) return spec;
    }
    return {};
  }

  function renderHardwareStrip() {
    const spec = hardwareSpec();
    const cores = (typeof navigator !== "undefined" && Number.isFinite(Number(navigator.hardwareConcurrency))) ? Number(navigator.hardwareConcurrency) : 0;
    const cpu = spec["CPU Model"] || (cores > 0 ? `${cores} logical cores` : "Unavailable");
    const gpuName = spec["GPU Model"] || "";
    const gpuMb = Number(spec["GPU Memory (MB)"]);
    const gpuMemory = Number.isFinite(gpuMb) && gpuMb > 0 ? ` · ${Math.round(gpuMb / 1024)} GB` : "";
    const gpu = gpuName ? `${gpuName}${gpuMemory}` : "Unavailable";
    const memGb = Number(spec["System Memory (GB)"]);
    const memory = Number.isFinite(memGb) && memGb > 0 ? `${Math.round(memGb)} GB` : "Unavailable";
    const osName = spec["OS Name"] || spec["OS Version"] || "Windows";
    const cards = [["PROCESSOR", cpu], ["GRAPHICS", gpu], ["MEMORY", memory], ["OS", osName]];
    return `<div class="hardware-strip">${cards.map(([label, value]) =>
      `<div class="hardware-card" title="${esc(value)}"><div class="hardware-label">${label}</div><div class="hardware-value">${esc(value)}</div></div>`).join("")}</div>`;
  }

  const FREECAM_KIT_DESC = "Meridian flies the camera along the same track for every build, at Series S settings. You can choose Series X on the Freecam page. Results are kept separate from kit results.";
  const ACTIVITY_KIT_DESC = "Plays from save games with scripted input: warm-ups 180 s, then prologue, open world, open world with ray tracing at its lowest, and city, 300 s each.";

  function kitDescription(label) {
    const text = String(label || "");
    if (!text) return "Active benchmark kit for this project.";
    return kitKeyFor(text) === "freecam" ? FREECAM_KIT_DESC : ACTIVITY_KIT_DESC;
  }

  function selectedBenchBuild() {
    const builds = Array.isArray(state && state.builds) ? state.builds : [];
    const existing = builds.find((card) => card && card.slug === selectedBuildSlug);
    if (existing) return existing;
    const preferred = builds.find((card) => card && !card.blocked && !buildHasExe(card))
      || builds.find((card) => card && !card.blocked)
      || builds[0] || null;
    selectedBuildSlug = preferred ? preferred.slug : null;
    return preferred;
  }

  function renderRunSetupBar() {
    const project = (state && state.project) || {};
    const options = kitOptionsFor(project);
    const selected = project.testKit || options[0];
    const selectedKey = kitKeyFor(selected, project.testKitKey);
    const kitSelectOptions = options.map((label) => ({
      value: label,
      label,
      title: kitKeyFor(label) !== "freecam" ? SCRIPTED_INPUT_NOTE : "",
    }));
    const scriptedNote = selectedKey !== "freecam" ? `<div class="run-setup-note">${esc(SCRIPTED_INPUT_NOTE)}</div>` : "";
    const builds = Array.isArray(state && state.builds) ? state.builds : [];
    const selectedCard = selectedBenchBuild();
    const buildOptions = builds.map((card) => ({
      value: card.slug,
      label: `${card.name || card.slug} (${buildStatusFor(card)})`,
    }));
    const buildPicker = builds.length
      ? `<div class="run-setup-select run-setup-build-select">${selectHtml("runSetupBuild", buildOptions, selectedCard ? selectedCard.slug : "")}</div>`
      : `<div class="run-setup-desc">No builds added yet. Use + Add build to paste a repo URL.</div>`;
    const buildBlocked = Boolean(selectedCard && selectedCard.blocked);
    const buildTitle = buildBlocked
      ? (selectedCard.unsafeReason || "This build is blocked as unsafe.")
      : (selectedCard ? `Build ${selectedCard.name || selectedCard.slug} with the active kit` : "Add a build first");
    return `<div class="glass-card run-setup-bar">
      <label class="field-label run-setup-label" for="runSetupKit">Kit</label>
      <div class="run-setup-kit-select">
        <div class="run-setup-select">${selectHtml("runSetupKit", kitSelectOptions, selected)}</div>
        ${scriptedNote}
      </div>
      <div class="run-setup-desc">${esc(kitDescription(selected))}</div>
      <button class="btn btn-sm" id="openKitSettings">Open kit settings</button>
      <label class="field-label run-setup-label" for="runSetupBuild">Build</label>
      ${buildPicker}
      <button class="btn btn-sm btn-primary" id="benchBuildSelected" ${!selectedCard || buildBlocked ? "disabled" : ""} title="${esc(buildTitle)}">Build</button>
    </div>`;
  }

  function renderBenchmarks() {
    const results = state.results || {};
    const history = results.history || [];
    const last = history.length ? history[history.length - 1] : null;
    const screen = results.screen || {};
    const avgFps = screen?.results?.["Average FPS"] ?? last?.capture ?? null;
    const p99 = last?.p99 ?? null;
    const freecamMode = activeKitKey() === "freecam";
    const freecamHistory = Array.isArray(freecam?.history) ? freecam.history : [];
    const newestFlight = freecamHistory[0] || null;
    const flightReport = newestFlight ? (newestFlight.measured || newestFlight.warmup || null) : null;
    const recentAvg = freecamMode ? (flightReport ? fpsText(flightReport.fps) : "-") : (avgFps ?? "-");
    const recentSecondLabel = freecamMode ? "1% Low" : "P99";
    const recentSecond = freecamMode ? (flightReport ? fpsText(flightReport.low_1pct_fps) : "-") : (p99 !== null && p99 !== undefined ? `${p99} ms` : "-");
    const gates = results.gates || {};
    const gateKeys = ["G1", "G2", "G3", "G4", "Item5"];
    const gateDots = gateKeys.map((g) => {
      const raw = gates[g] || "-";
      const status = displayGateStatus(g, raw);
      const cls = status === "PASS" ? "pass" : status === "MANUAL" ? "manual" : status === "HOLD" ? "hold" : status === "FAIL" ? "fail" : "idle";
      const tip = gateTooltip(g, raw);
      return `<span class="gate-dot-wrap"${tip ? ` title="${esc(tip)}"` : ""}><i class="gate-dot ${cls}"></i>${esc(gateId(g))}</span>`;
    }).join("");
    const consoleText = liveLogLines.length ? liveLogLines.join("\n") : "Runner output will stream here.";
    return `<div class="view benchmarks-view">
      ${renderHardwareStrip()}
      ${renderRunSetupBar()}
      <div class="glass-card inline-notice ${benchNotice ? "" : "hidden"}" id="benchInlineNotice" role="status">${noticeHtml(benchNotice)}</div>
      <div class="glass-card status-strip" id="statusStrip">
        <div class="strip-title">LIVE RUN STATUS</div>
        <span class="state" id="liveState">IDLE</span>
        <span class="pass" id="livePass">Scene: -</span>
        <span class="metric" id="liveElapsed">Elapsed: 0.0s</span>
        <span class="metric" id="liveFps">Live FPS: -</span>
        <span class="metric" id="liveVram">VRAM: -</span>
        <span class="metric" id="liveFrametime">Frame: -</span>
        <span class="metric" id="liveDraws">Draws: -</span>
      </div>
      <div class="bench-split">
        <section class="bench-main">
          <div class="glass-card console-card">
            <div class="console-head"><h2>Live Console</h2><div class="console-head-actions"><span class="console-sub">run:log</span><button class="btn btn-sm console-logs-btn" id="openLiveLogsFolder" title="Open the folder with the logs">Open Logs Folder</button></div></div>
            <pre class="live-console" id="liveConsole">${esc(consoleText)}</pre>
          </div>
        </section>
        <aside class="bench-side">
          <div class="glass-card recent-card">
            <div class="recent-head"><h2>Recent Run</h2><button class="link-btn" id="viewResultsLink">View Results</button></div>
            <div class="recent-metrics">
              <div class="recent-stat"><div class="k">Avg FPS</div><div class="v">${esc(recentAvg)}</div></div>
              <div class="recent-stat"><div class="k">${esc(recentSecondLabel)}</div><div class="v">${esc(recentSecond)}</div></div>
            </div>
            ${freecamMode ? (newestFlight ? `<div class="hint">Track: ${esc(flightTrack(newestFlight))}</div>` : "") : `<div class="gate-dots">${gateDots}</div>`}
          </div>
          ${renderQueueCard()}
        </aside>
      </div>
    </div>`;
  }

  function wireBenchmarks() {
    wireQueue();
    const abort = $("#abortRun");
    if (abort) abort.onclick = () => { pushLiveLog("Abort requested"); call("abort_run"); };
    const viewResults = $("#viewResultsLink");
    if (viewResults) viewResults.onclick = () => {
      selectedRunId = null;
      const kitKey = activeKitKey();
      resultsTab = kitKey === "freecam" ? "freecam" : "savegame";
      lastKitKeyForTab = kitKey;
      current = "results";
      updateNav();
      updateTopbar();
      renderView();
    };
    const liveLogs = $("#openLiveLogsFolder");
    if (liveLogs) liveLogs.onclick = () => call("open_elevated_logs_folder");
    const runKit = $("#runSetupKit");
    if (runKit) runKit.onchange = () => call("set_test_kit", runKit.value);
    const runBuild = $("#runSetupBuild");
    if (runBuild) runBuild.onchange = () => {
      selectedBuildSlug = runBuild.value || null;
      const card = (state.builds || []).find((b) => b.slug === selectedBuildSlug) || null;
      const buildBtn = $("#benchBuildSelected");
      if (buildBtn) {
        const blocked = Boolean(card && card.blocked);
        buildBtn.disabled = !card || blocked;
        buildBtn.title = blocked
          ? (card.unsafeReason || "This build is blocked as unsafe.")
          : (card ? `Build ${card.name || card.slug} with the active kit` : "Add a build first");
      }
    };
    const benchBuild = $("#benchBuildSelected");
    if (benchBuild) benchBuild.onclick = () => {
      const slug = runBuild ? runBuild.value : selectedBuildSlug;
      if (!slug) {
        const msg = "Add a build first.";
        showBenchNotice(msg);
        toast(msg);
        return;
      }
      const card = (state.builds || []).find((b) => b.slug === slug);
      if (card && card.blocked) {
        const msg = card.unsafeReason || "This build is blocked as unsafe.";
        showBenchNotice(msg);
        toast(msg);
        return;
      }
      selectedBuildSlug = slug;
      showBenchNotice("");
      pushLiveLog(`Building build: ${slug}`);
      call("build_build", slug);
    };
    const kitSettings = $("#openKitSettings");
    if (kitSettings) kitSettings.onclick = () => { current = "settings"; updateNav(); updateTopbar(); renderView(); };
    const consoleEl = $("#liveConsole");
    if (consoleEl) consoleEl.scrollTop = consoleEl.scrollHeight;
  }

  function renderBuildRows() {
    const builds = Array.isArray(state.builds) ? state.builds : [];
    if (!builds.length) {
      return `<tr><td colspan="5" class="empty-state">No builds yet. Use + Add Build and paste a repo URL.</td></tr>`;
    }
    return builds.map((card) => {
      const slug = esc(card.slug);
      const name = card.name || card.slug;
      const blocked = Boolean(card.blocked);
      const statusTip = blocked ? `Why blocked: ${card.unsafeReason || "unsafe build"}` : "";
      const statusHtml = blocked
        ? `<span class="status-dot blocked"></span><span class="status-label" title="${esc(statusTip)}">Blocked \u00b7 unsafe</span>`
        : `<span class="status-dot ${buildDotClassFor(card)}"></span><span class="status-label">${esc(buildStatusFor(card))}</span>`;
      const path = card.path && card.path !== "not built yet" && card.path !== "not installed" ? card.path : "";
      const sourceMain = card.source || path || "-";
      const pathMeta = card.source && path ? `<div class="build-meta builds-path-meta" title="${esc(path)}">${esc(path)}</div>` : "";
      const canRun = !blocked && buildHasExe(card);
      const actionButtons = blocked
        ? ["Build", "Run", "Queue"].map((label) => `<button class="btn btn-sm" disabled title="${esc(statusTip)}">${label}</button>`).join("")
        : `${card.needsLauncherRepair ? `<button class="btn btn-sm row-repair" data-build-repair="${slug}" title="Rebuild ${esc(name)} with the native mod hook so this kit can run its linked game copy">Repair launcher</button>` : ""}
          ${canRun ? `<button class="btn btn-sm row-run" data-build-run="${slug}">Run</button>` : `<button class="btn btn-sm row-build" data-build-build="${slug}">Build</button>`}
          ${!card.queued && canRun ? `<button class="btn btn-sm row-action" data-build-queue="${slug}">Queue</button>` : ""}`;
      return `<tr class="build-row ${blocked ? "blocked-row" : ""} ${selectedBuildSlug === card.slug ? "selected" : ""}" data-build-row="${slug}">
        <td class="build-name-cell"><strong>${esc(name)}</strong><div class="build-meta">${slug}${card.local ? " \u00b7 Local" : ""}</div></td>
        <td class="builds-source-cell"><span class="mono path-text" title="${esc(sourceMain)}">${esc(sourceMain)}</span>${pathMeta}</td>
        <td><span class="ref-pill mono">${esc(card.revision || "latest")}</span></td>
        <td>${statusHtml}</td>
        <td class="builds-actions-cell"><div class="row-actions">${actionButtons}
          <button class="icon-btn" data-build-open="${slug}" ${card.folder ? `title="Open Folder: ${esc(card.folder)}" aria-label="Open Folder"` : `disabled title="Build folder not created yet" aria-label="Build folder not created yet" aria-disabled="true"`}>
            <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M3 6a2 2 0 0 1 2-2h5l2 2h7a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V6Zm2 3v9h14V9H5Z"/></svg>
          </button>
          <button class="btn btn-sm btn-danger row-delete" data-build-delete="${slug}" title="Removes the build from Meridian's list. Its files stay on this PC.">Remove from Meridian</button>
        </div></td>
      </tr>`;
    }).join("");
  }

  function nvidiaHeapSelectValue(raw) {
    if (raw === null || raw === undefined || raw === "") return "";
    const mb = Number(raw);
    return mb === 1024 || mb === 2048 ? String(mb) : "";
  }

  function nvidiaHeapPayloadValue(raw) {
    const text = String(raw ?? "");
    if (text === "1024") return 1024;
    if (text === "2048") return 2048;
    return null;
  }

  function selectedBuildCardForConfig() {
    const builds = Array.isArray(state && state.builds) ? state.builds : [];
    return builds.find((card) => card && card.slug === selectedBuildSlug) || null;
  }

  const HEAP_HELP = "Shader heap size in the NVIDIA driver profile of this build. 2048 MB is recommended: with the driver's 512 MB, long flights can crash. Meridian sets it when a run starts, which needs administrator rights once. It then stays in the driver until you change it.";

  // What the driver holds now, not what the menu asks for.
  function heapPills(heap) {
    if (!heap || !heap.state) return "";
    const from = heap.profile ? ` Driver profile: ${heap.profile}.` : "";
    const known = heap.active_mb !== null && heap.active_mb !== undefined;
    const active = known ? pill(`Active: ${heap.active_mb} MB`, heap.state === "active" ? "pass" : "hold", `${heap.text}.${from}`) : "";
    if (heap.state === "active") return active;
    if (heap.state === "needs_admin") return active + pill(`${heap.wanted_mb} MB: Needs Admin / UAC to apply`, "hold",
      "Close Meridian, right-click it and choose Run as administrator, then run this build once. The setting stays in the driver, so later runs do not need it.");
    if (heap.state === "pending") return active + pill(`${heap.wanted_mb} MB: set when a run starts`, "hold", heap.text);
    if (heap.state === "failed") return active + pill(`${heap.wanted_mb} MB: not applied`, "hold", heap.text);
    return pill("Heap unknown", "hold", heap.text);
  }

  async function showHeapState() {
    const slug = selectedBuildSlug;
    if (!slug || !$("#buildNvidiaHeapState")) return;
    const answer = await call("nvidia_heap_state", slug);
    const box = $("#buildNvidiaHeapState"); // the page may have been drawn again, or another build picked
    if (box && slug === selectedBuildSlug) box.innerHTML = heapPills(answer?.heap);
  }

  function renderBuildConfigPanel() {
    const card = selectedBuildCardForConfig();
    const heapValue = nvidiaHeapSelectValue(card ? card.nvidia_heap_mb : null);
    const target = card ? (card.name || card.slug) : "No build selected";
    const targetMeta = card ? card.slug : "Select a build in the list.";
    return `<div class="build-config-head">
        <h2>Build Configuration</h2>
        <span class="build-config-target" title="${esc(targetMeta)}">${esc(target)}</span>
      </div>
      <div class="build-config-field">
        <label class="field-label" for="buildNvidiaHeap" title="${HEAP_HELP}">NVIDIA Heap Profile</label>
        <div class="build-config-heap" id="buildNvidiaHeapState" role="status"></div>
        <div class="select-wrap build-config-select">
          <select id="buildNvidiaHeap" ${card ? "" : "disabled"} aria-label="NVIDIA Heap Profile" title="${HEAP_HELP}">
            <option value="" ${heapValue === "" ? "selected" : ""} title="2048 MB on NVIDIA GPUs">Auto (2048 MB)</option>
            <option value="1024" ${heapValue === "1024" ? "selected" : ""}>1024 MB</option>
            <option value="2048" ${heapValue === "2048" ? "selected" : ""}>2048 MB</option>
          </select>
          <svg class="chevron" viewBox="0 0 24 24" aria-hidden="true"><path d="m7 9 5 5 5-5" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>
        </div>
      </div>`;
  }

  function wireBuildConfigPanel() {
    const panel = $("#buildConfigPanel");
    if (!panel) return;
    panel.innerHTML = renderBuildConfigPanel();
    const select = $("#buildNvidiaHeap", panel);
    showHeapState();
    if (select) {
      select.dataset.previous = select.value;
      select.onfocus = () => { select.dataset.previous = select.value; };
      select.onchange = async () => {
        const slug = selectedBuildSlug;
        if (!slug) return;
        const previous = select.dataset.previous || select.value;
        const next = select.value;
        select.disabled = true;
        const result = await call("save_build_settings", slug, { nvidia_heap_mb: nvidiaHeapPayloadValue(next) });
        if (!result || result.ok === false) {
          select.value = previous;
          select.dataset.previous = previous;
          select.disabled = false;
          return;
        }
        select.dataset.previous = next;
        if (!result.state) await refreshState();
      };
    }
  }

  function renderBuilds() {
    return `<div class="view builds-view">
      <div class="glass-card inline-notice ${benchNotice ? "" : "hidden"}" id="benchInlineNotice" role="status">${noticeHtml(benchNotice)}</div>
      <div class="glass-card build-config-card" id="buildConfigPanel">${renderBuildConfigPanel()}</div>
      <div class="glass-card builds-list-card">
        <div class="builds-list-head">
          <h2>Builds</h2><span class="build-count">${(state.builds || []).length}</span>
          <div class="builds-list-controls">
            <button class="btn btn-sm btn-primary" id="openAddBuild">+ Add Build</button>
            <button class="btn btn-sm" id="importLocalBuild">Import Local</button>
          </div>
        </div>
        <div class="table-wrap builds-list-wrap">
          <table class="build-table builds-list">
            <thead><tr><th>Build</th><th>Source / Path</th><th>Ref</th><th>Status</th><th>Actions</th></tr></thead>
            <tbody>${renderBuildRows()}</tbody>
          </table>
        </div>
      </div>
    </div>`;
  }

  function wireBuilds() {
    const add = $("#openAddBuild");
    if (add) add.onclick = openModal;
    const imp = $("#importLocalBuild");
    if (imp) imp.onclick = () => call("import_local_build", false);
    $$("tr[data-build-row]", $("#viewRoot")).forEach((row) => {
      row.onclick = (event) => {
        if (event.target && event.target.closest("button")) return;
        selectedBuildSlug = row.dataset.buildRow;
        $$("tr[data-build-row]", $("#viewRoot")).forEach((other) => {
          other.classList.toggle("selected", other.dataset.buildRow === selectedBuildSlug);
        });
        wireBuildConfigPanel();
      };
    });
    wireBuildConfigPanel();
    const run = $("#runSelectedBuild");
    if (run) run.onclick = () => {
      if (!selectedBuildSlug) {
        showBenchNotice("Select a build row first.");
        toast("Select a build row first");
        return;
      }
      const selectedCard = (state.builds || []).find((b) => b.slug === selectedBuildSlug);
      if (selectedCard && selectedCard.blocked) {
        const msg = selectedCard.unsafeReason || "This build is blocked as unsafe.";
        showBenchNotice(msg);
        toast(msg);
        return;
      }
      if (!buildHasExe(selectedCard)) {
        const name = selectedCard?.name || selectedBuildSlug;
        const msg = `Build '${name}' is not built yet. Click Build first.`;
        showBenchNotice(msg);
        toast(msg);
        pushLiveLog(msg);
        return;
      }
      showBenchNotice("");
      pushLiveLog(`Starting selected build: ${selectedBuildSlug}`);
      call("run_selected_build", selectedBuildSlug);
    };
    $$("[data-build-open]", $("#viewRoot")).forEach((btn) => {
      if (btn.disabled) return;
      btn.onclick = () => call("open_build_folder", btn.dataset.buildOpen);
    });
    $$("[data-build-build]", $("#viewRoot")).forEach((btn) => { if (btn.disabled) return; btn.onclick = () => {
      selectedBuildSlug = btn.dataset.buildBuild;
      showBenchNotice("");
      pushLiveLog(`Building build: ${btn.dataset.buildBuild}`);
      call("build_build", btn.dataset.buildBuild);
    }; });
    $$("[data-build-repair]", $("#viewRoot")).forEach((btn) => { if (btn.disabled) return; btn.onclick = () => {
      selectedBuildSlug = btn.dataset.buildRepair;
      showBenchNotice("");
      pushLiveLog(`Repairing launcher: ${btn.dataset.buildRepair}`);
      call("build_build", btn.dataset.buildRepair);
    }; });
    $$("[data-build-run]", $("#viewRoot")).forEach((btn) => { if (btn.disabled) return; btn.onclick = () => {
      selectedBuildSlug = btn.dataset.buildRun;
      showBenchNotice("");
      pushLiveLog(`Run build: ${btn.dataset.buildRun}`);
      call("run_build", btn.dataset.buildRun);
    }; });
    $$("[data-build-queue]", $("#viewRoot")).forEach((btn) => { if (btn.disabled) return; btn.onclick = () => call("enqueue_build", btn.dataset.buildQueue); });
    $$("[data-build-delete]", $("#viewRoot")).forEach((btn) => {
      if (btn.disabled) return;
      btn.onclick = async (event) => {
        event.stopPropagation();
        const slug = btn.dataset.buildDelete;
        const card = (state.builds || []).find((b) => String(b.slug || "").toLowerCase() === String(slug || "").toLowerCase());
        const name = (card && card.name) || slug;
        const folder = card && card.path && card.path !== "not built yet" && card.path !== "not installed" ? card.path : "";
        const confirmLines = [
          `Remove "${name}" from Meridian?`,
          "",
          "Only the list entry goes away. The build's files stay on this PC",
        ];
        if (folder) confirmLines.push("", `Folder: ${folder}`);
        if (!window.confirm(confirmLines.join("\n"))) return;
        const result = await call("delete_build", slug);
        if (result && result.ok) {
          if (selectedBuildSlug === slug) selectedBuildSlug = null;
          await refreshState();
        }
      };
    });
    const consoleEl = $("#liveConsole");
    if (consoleEl) consoleEl.scrollTop = consoleEl.scrollHeight;
  }

  function renderQueueCard() {
    const rows = state.queue || [];
    const showPresentmon = Boolean(state?.presentmonProblem) && rows.some((row) => {
      if (row.paused) return false;
      const key = String(row.testKitKey || "").trim().toLowerCase() || kitKeyFor(row.testKit);
      return key !== "freecam";
    });
    const body = rows.length ? rows.map((row) => `
      <tr data-queue-id="${esc(row.id)}" class="${selectedQueue.has(row.id) ? "selected" : ""}">
        <td><strong>${esc(row.name)}</strong><div class="build-meta">${esc(row.slug)}</div></td>
        <td class="mono">${esc(row.revision)}</td>
        <td>${esc(row.testKit)}</td>
        <td><div>${pill(row.status)}</div>${row.lastResult ? `<div class="build-meta queue-last-result">${esc(row.lastResult)}</div>` : ""}${row.lastResult && PERM_BLOCK_RE.test(row.lastResult) ? `<div class="queue-perm-fix">${permFixButtonHtml(row.lastResult)}</div>` : ""}</td>
      </tr>`).join("") : "";
    const table = rows.length ? `<div class="table-wrap"><table>
        <thead><tr><th>Build</th><th>Commit/Tag</th><th>Test Kit</th><th>Status</th></tr></thead>
        <tbody>${body}</tbody>
      </table></div>` : `<div class="queue-empty">
        <div class="queue-empty-title">Run queue is empty</div>
        <div class="queue-empty-copy">Paste a repo URL to add a build.</div>
        <div class="queue-empty-actions">
          <button class="btn btn-sm" id="queueOpenBuilds">Open Builds</button>
          <button class="btn btn-sm btn-primary" id="queueAddBuild">+ Add build</button>
        </div>
      </div>`;
    return `<div class="glass-card queue-card">
      <h2 class="card-title">Run Queue</h2>
      <p class="card-sub">Select rows to reorder, pause, remove or run.</p>
      ${table}
      ${showPresentmon ? `<p class="card-sub" role="alert">${esc(state.presentmonProblem)}</p>` : ""}
      <div class="queue-toolbar">
        <div class="toolbar-group">
          <button class="btn btn-sm" data-queue-action="up">Up</button>
          <button class="btn btn-sm" data-queue-action="down">Down</button>
          <button class="btn btn-sm" data-queue-action="pause">Pause / Resume</button>
          <button class="btn btn-sm btn-danger" data-queue-action="remove">Remove</button>
        </div>
        <div class="toolbar-group">
          <button class="btn btn-sm" data-queue-action="run_selected">Run Selected</button>
          <button class="btn btn-sm btn-primary" data-queue-action="run_queue"${showPresentmon ? " disabled" : ""}>Run Queue</button>
          <button class="btn btn-sm btn-danger" id="abortRun">Abort</button>
        </div>
      </div>
    </div>`;
  }

  function wireQueue() {
    $$("tr[data-queue-id]", $("#viewRoot")).forEach((row) => {
      row.onclick = () => {
        const id = row.dataset.queueId;
        if (selectedQueue.has(id)) selectedQueue.delete(id); else selectedQueue.add(id);
        row.classList.toggle("selected", selectedQueue.has(id));
      };
      row.ondblclick = () => call("queue_action", "run_selected", [row.dataset.queueId]);
    });
    $$("[data-queue-action]", $("#viewRoot")).forEach((btn) => {
      btn.onclick = () => {
        const ids = Array.from(selectedQueue);
        const action = btn.dataset.queueAction;
        if (action === "pause" && !ids.length) {
          toast("Select a queue item first");
          return;
        }
        call("queue_action", action, ids);
      };
    });
    const openBuilds = $("#queueOpenBuilds");
    if (openBuilds) openBuilds.onclick = () => { current = "builds"; updateNav(); updateTopbar(); renderView(); };
    const addBuild = $("#queueAddBuild");
    if (addBuild) addBuild.onclick = openModal;
  }

  function kvRows(obj) {
    return Object.entries(obj || {}).map(([k, v]) =>
      `<div class="kv"><span class="k">${esc(k)}</span><span class="v">${esc(v ?? "-")}</span></div>`).join("");
  }

  function kvSection(title, obj, inline = false) {
    if (!Object.keys(obj || {}).length) return "";
    if (inline) {
      const items = Object.entries(obj || {}).map(([k, v]) =>
        `<span class="kv-inline"><span class="k">${esc(k)}:</span> <span class="v">${esc(v ?? "-")}</span></span>`).join("");
      return `<div class="sub-heading">${esc(title)}</div>
            <div class="kv-list kv-list-wrap">${items}</div>`;
    }
    return `<div class="sub-heading">${esc(title)}</div>
            <div class="kv-list">${kvRows(obj)}</div>`;
  }

  // ------------------------------------------------- results: runs, ranking, ZIP actions
  const NO_ZIP = "No ZIP found";
  const DOT = " \u00b7 ";
  const FOLDER_ICON = `<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M3 6a2 2 0 0 1 2-2h5l2 2h7a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V6Zm2 3v9h14V9H5Z"/></svg>`;
  // first: direction a column starts with, so the best value (or the newest run) comes first.
  const RANK_COLUMNS = {
    avgFps: { label: "Avg FPS", first: "desc", hint: "Average FPS. Higher is better." },
    low1Fps: { label: "1% Low", first: "desc", hint: "1% Low FPS. Higher is better." },
    low01Fps: { label: "0.1% Low", first: "desc", hint: "0.1% Low FPS. Higher is better." },
    frameTimeMs: { label: "Frame Time (ms)", first: "asc", hint: "P99 frame time. Lower is better. ~ marks a value derived from the 1% Low." },
    date: { label: "Date", first: "desc", hint: "Date of the run." },
  };

  const toNum = (value) => {
    if (value === null || value === undefined || value === "") return null;
    const n = Number(value);
    return Number.isFinite(n) ? n : null;
  };
  const oneDecimal = (value) => {
    const n = toNum(value);
    return n === null ? "-" : n.toFixed(1);
  };
  const signedDecimal = (value) => {
    const text = Math.abs(value).toFixed(1);
    return text === "0.0" ? text : `${value < 0 ? "-" : "+"}${text}`;
  };
  // Windows paths from fs::canonicalize start with \\?\ and imports can use either slash.
  const cleanPath = (path) => String(path ?? "").replace(/^\\\\\?\\UNC\\/i, "\\\\").replace(/^\\\\\?\\/, "");
  const pathKey = (path) => cleanPath(path).replace(/\//g, "\\").toLowerCase();
  const fileName = (path) => String(path ?? "").split(/[\\/]/).pop();

  // The Rust backend sends every imported run. The pywebview backend sends only its latest results screen.
  function resultRuns() {
    const data = (state && state.results) || {};
    if (Array.isArray(data.runs)) return data.runs;
    const screen = data.screen || {};
    if (!Object.keys(screen).length) return [];
    const res = screen.results || {};
    return [{
      id: "latest",
      label: data.screenLabel || data.latestLabel || screen.runId || "Latest run",
      build: (screen.systemSpecification || {})["Build Commit & Tag"] || "",
      kit: KIT_ACTIVITY_LABEL,
      profile: (screen.settings || {})["Preset Name"] || "",
      date: screen.generatedUtc || "",
      zip_path: "",
      status: "Recorded",
      hasScreen: true,
      hasPng: true,
      avgFps: res["Average FPS"],
      low1Fps: res["1% Low FPS"],
      low01Fps: res["0.1% Low FPS"],
      screen,
    }];
  }

  const runHasData = (run) => Boolean(run && (run.hasScreen || run.hasSummary));

  // Optional heap auto-retry fields from newer backends. Old result JSON lacks them.
  const HEAP_RETRY_BADGE = "2048 MB heap needed (auto-retried)";
  const HEAP_RETRY_OK_NOTE = "Initial run failed; retry succeeded with 2048 MB heap.";
  const HEAP_RETRY_FAILED_NOTE = "Retried with 2048 MB heap (failed)";

  function heapRetrySources(run) {
    const list = [];
    const add = (value) => {
      if (value && typeof value === "object" && !Array.isArray(value)) list.push(value);
    };
    add(run);
    const screen = run && run.screen;
    add(screen);
    for (const key of ["results", "settings", "summary", "runSummary", "run_summary", "runInfo", "run_info", "heapRetry", "heap_retry", "retry", "meta", "metadata", "result"]) {
      add(screen && screen[key]);
    }
    for (const key of ["summary", "runSummary", "run_summary", "runInfo", "run_info", "result", "heapRetry", "heap_retry", "retry", "meta", "metadata"]) {
      add(run && run[key]);
    }
    return list;
  }

  function heapRetryValue(run, names) {
    const sources = heapRetrySources(run);
    const nested = [];
    for (const obj of sources) {
      for (const key of ["heapRetry", "heap_retry", "autoRetry", "auto_retry", "retry"]) {
        const value = obj[key];
        if (value && typeof value === "object" && !Array.isArray(value)) nested.push(value);
      }
    }
    for (const obj of sources.concat(nested)) {
      for (const name of names) {
        if (!Object.prototype.hasOwnProperty.call(obj, name)) continue;
        const value = obj[name];
        if (value !== undefined && value !== null) return value;
      }
    }
    return undefined;
  }

  function heapRetryBool(value) {
    if (value === true || value === false) return value;
    if (typeof value === "string") {
      const text = value.trim().toLowerCase();
      if (text === "true" || text === "yes" || text === "1") return true;
      if (text === "false" || text === "no" || text === "0") return false;
    }
    if (value === 1) return true;
    if (value === 0) return false;
    return null;
  }

  function heapRetryMarkedAuto(run) {
    const flagNames = [
      "auto_retry", "autoRetry", "auto_retry_used", "autoRetryUsed",
      "is_auto_retry", "isAutoRetry", "auto_retried", "autoRetried",
      "initial_run_failed", "initialRunFailed", "first_attempt_failed", "firstAttemptFailed",
      "retried_after_failure", "retriedAfterFailure",
    ];
    for (const name of flagNames) {
      if (heapRetryBool(heapRetryValue(run, [name])) === true) return true;
    }
    const reasonNames = [
      "retry_reason", "retryReason", "heap_retry_reason", "heapRetryReason",
      "retry_cause", "retryCause", "auto_retry_reason", "autoRetryReason",
    ];
    for (const name of reasonNames) {
      const value = heapRetryValue(run, [name]);
      if (typeof value === "string" && /heap|2048|nvidia|auto/i.test(value)) return true;
    }
    const modeNames = ["retry_mode", "retryMode", "retry_kind", "retryKind", "retry_type", "retryType"];
    for (const name of modeNames) {
      const value = heapRetryValue(run, [name]);
      if (typeof value === "string" && /auto|heap/i.test(value)) return true;
    }
    for (const name of ["heap_retry_attempt", "heapRetryAttempt"]) {
      const attempt = Number(heapRetryValue(run, [name]));
      if (Number.isFinite(attempt) && attempt > 0) return true;
    }
    for (const name of ["heap_retry_count", "heapRetryCount", "auto_retry_count", "autoRetryCount"]) {
      const count = Number(heapRetryValue(run, [name]));
      if (Number.isFinite(count) && count > 0) return true;
    }
    return false;
  }

  function heapRetryStatusIsFailure(text) {
    const s = String(text ?? "").trim().toUpperCase();
    if (!s) return false;
    return /(^|[^A-Z])(FAIL|FAILED|FAILURE|CRASHED|CRASH|CANCELLED|CANCELED|ERROR|TIMEOUT|TIMED_OUT|ABORTED|REJECTED|KILLED)([^A-Z]|$)/.test(s);
  }

  function heapRetryStatusIsSuccess(text) {
    const s = String(text ?? "").trim().toUpperCase();
    if (!s) return false;
    return /(^|[^A-Z])(SUCCESS|SUCCEEDED|SUCCESSFUL|PASS|PASSED|OK|COMPLETED|COMPLETE)([^A-Z]|$)/.test(s);
  }

  function heapRetryExitIsFailure(value) {
    if (value === null || value === undefined || value === "") return null;
    const n = Number(value);
    if (!Number.isFinite(n)) return null;
    return n !== 0;
  }

  function heapRetryExplicitOutcome(run) {
    const boolKeys = [
      "heap_retry_succeeded", "heapRetrySucceeded",
      "heap_retry_success", "heapRetrySuccess",
      "heap_retry_ok", "heapRetryOk",
      "retry_succeeded", "retrySucceeded",
      "retry_success", "retrySuccess",
      "retry_ok", "retryOk",
    ];
    for (const key of boolKeys) {
      const flag = heapRetryBool(heapRetryValue(run, [key]));
      if (flag !== null) return flag ? "success" : "failure";
    }
    const outcomeKeys = [
      "heap_retry_outcome", "heapRetryOutcome",
      "heap_retry_result", "heapRetryResult",
      "heap_retry_status", "heapRetryStatus",
      "retry_outcome", "retryOutcome",
      "retry_status", "retryStatus",
    ];
    for (const key of outcomeKeys) {
      const value = heapRetryValue(run, [key]);
      if (typeof value !== "string") continue;
      if (heapRetryStatusIsFailure(value)) return "failure";
      if (heapRetryStatusIsSuccess(value)) return "success";
    }
    const exitKeys = ["heap_retry_exit_code", "heapRetryExitCode", "retry_exit_code", "retryExitCode"];
    for (const key of exitKeys) {
      const failed = heapRetryExitIsFailure(heapRetryValue(run, [key]));
      if (failed !== null) return failed ? "failure" : "success";
    }
    return "";
  }

  function heapRetryHasFailureStatus(run) {
    const sources = heapRetrySources(run);
    const statusKeys = [
      "overallStatus", "overall_status", "runStatus", "run_status",
      "resultStatus", "result_status", "outcomeStatus", "outcome_status",
      "attemptStatus", "attempt_status", "status",
    ];
    for (const obj of sources) {
      for (const key of statusKeys) {
        const value = obj[key];
        if (typeof value === "string" && heapRetryStatusIsFailure(value)) return true;
      }
    }
    for (const row of runPassRows(run)) {
      if (row && typeof row.status === "string" && heapRetryStatusIsFailure(row.status)) return true;
    }
    const exitKeys = [
      "exit_code", "exitCode", "process_exit_code", "processExitCode",
      "runner_exit_code", "runnerExitCode", "heap_retry_exit_code", "heapRetryExitCode",
    ];
    for (const obj of sources) {
      for (const key of exitKeys) {
        if (!Object.prototype.hasOwnProperty.call(obj, key)) continue;
        if (heapRetryExitIsFailure(obj[key]) === true) return true;
      }
    }
    return false;
  }

  function heapRetryInfo(run) {
    if (!run) return null;
    const used = heapRetryBool(heapRetryValue(run, ["heap_retry_used", "heapRetryUsed"]));
    const heapMb = toNum(heapRetryValue(run, ["applied_nvidia_heap_mb", "appliedNvidiaHeapMb"]));
    let retried = false;
    if (used === true) retried = true;
    else if (used === false) retried = false; // explicitly manual result, never relabel it
    else if (heapMb === 2048 && heapRetryMarkedAuto(run)) retried = true;
    if (!retried) return null;
    const explicit = heapRetryExplicitOutcome(run);
    const failed = explicit ? explicit === "failure" : heapRetryHasFailureStatus(run);
    return {
      label: HEAP_RETRY_BADGE,
      subtitle: failed ? HEAP_RETRY_FAILED_NOTE : HEAP_RETRY_OK_NOTE,
      failed,
    };
  }

  function heapRetryNotice(run) {
    const info = heapRetryInfo(run);
    if (!info) return "";
    return `<div class="heap-retry-note">
        <span class="pill heap-retry-pill" title="${esc(info.subtitle)}">${esc(info.label)}</span>
        <span class="heap-retry-sub">${esc(info.subtitle)}</span>
      </div>`;
  }

  function heapRetryRankNote(run) {
    const info = heapRetryInfo(run);
    if (!info) return "";
    return `<div class="rank-sub heap-retry-rank" title="${esc(info.subtitle)}"><span class="pill heap-retry-pill">${esc(info.label)}</span></div>`;
  }

  function runTime(run) {
    const stored = Date.parse(run.date || "");
    return Number.isFinite(stored) ? stored : toNum(run.timestamp);
  }

  function runDateText(run) {
    const time = runTime(run);
    if (time === null) return "";
    const d = new Date(time);
    const two = (n) => String(n).padStart(2, "0");
    return `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())} ${two(d.getHours())}:${two(d.getMinutes())}`;
  }

  function runRefText(run) {
    if (run.version && run.commit) return `${run.version} (${run.commit})`;
    return run.version || run.commit || "";
  }

  const isLinuxRun = (run) => String((run && run.platform) || "").startsWith("linux");

  // Where Windows and Linux runs share a list, the Linux ones say so.
  function linuxPill(run) {
    return isLinuxRun(run) ? ` ${pill("Linux", "platform", "Ran on Linux through Proton. Not comparable with Windows runs.")}` : "";
  }

  function runOptionLabel(run) {
    const name = [run.build || run.label || "Run", runRefText(run)].filter(Boolean).join(" ");
    const fps = toNum(run.avgFps) !== null ? `${oneDecimal(run.avgFps)} FPS avg` : runHasData(run) ? "no FPS data" : run.status;
    return [name, isLinuxRun(run) ? "Linux" : "", run.profile, runDateText(run), fps].filter(Boolean).join(DOT);
  }

  const runStatusClass = (run) => (runHasData(run) ? badgeClass(run.status) : "hold");

  function runStatusPill(run) {
    const out = outcomeInfo(run);
    if (out) return pill(out.label, out.cls, out.reason);
    return pill(run.status || "-", runStatusClass(run));
  }

  // Newest first by run time. Runs without a time go last, the most recently imported one first.
  function newestFirst(runs) {
    return runs.map((run, index) => ({ run, index, time: runTime(run) ?? -Infinity }))
      .sort((a, b) => (a.time === b.time ? b.index - a.index : b.time - a.time))
      .map((entry) => entry.run);
  }

  function defaultRun(runs) {
    const ordered = newestFirst(runs);
    return ordered.find(runHasData) || ordered[0] || null;
  }

  function selectedRun(runs) {
    return runs.find((run) => run.id === selectedRunId) || defaultRun(runs);
  }

  function runByZip(zip) {
    const key = pathKey(zip);
    return key ? resultRuns().find((run) => pathKey(run.zip_path) === key) : undefined;
  }

  function zipButtonAttrs(run, action) {
    return run.zip_path ? `title="${esc(`${action}: ${run.zip_path}`)}"` : `disabled title="${NO_ZIP}"`;
  }

  async function openResultZip(path, selectInFolder) {
    if (!path) {
      if (selectInFolder) {
        const result = await call("open_kit_zips_folder");
        if (result && result.ok) toast("Opened active kit zips folder");
        return;
      }
      toast(NO_ZIP);
      return;
    }
    const method = selectInFolder ? "open_result_zip_folder" : "open_result_zip";
    const bridge = api();
    if (bridge && typeof bridge[method] !== "function" && typeof bridge.open_path === "function") {
      await call("open_path", cleanPath(path)); // pywebview: opens the folder that holds the file
      return;
    }
    const result = await call(method, path);
    if (!result) return;
    if (result.ok) toast(`${selectInFolder ? "Opened folder of" : "Opened"} ${fileName(path)}`);
    else await refreshState(); // the ZIP is gone: reload so its buttons turn off
  }

  function rerenderResults(focusSelector) {
    renderView();
    const root = $("#viewRoot");
    if (!root) return;
    const el = typeof focusSelector === "function" ? focusSelector(root) : (focusSelector ? $(focusSelector, root) : null);
    if (el) el.focus({ preventScroll: true });
  }

  function selectRun(id) {
    selectedRunId = id;
    resultsMode = "runs";
    resultsFilter = { ...resultsFilter, text: "", console: "" };
    rerenderResults((root) => $$("[data-run-toggle]", root).find((btn) => btn.dataset.runToggle === id));
    $(".run-row.open")?.scrollIntoView({ block: "nearest" });
  }

  function toggleRunRow(id) {
    selectedRunId = selectedRunId === id ? null : id;
    rerenderResults((root) => $$("[data-run-toggle]", root).find((btn) => btn.dataset.runToggle === id));
  }

  function selectResultsTab(tab, focus) {
    const next = tab === "freecam" ? "freecam" : "savegame";
    resultsTab = next;
    lastKitKeyForTab = activeKitKey();
    selectedRunId = null;
    resultsFilter = { ...resultsFilter, text: "", console: "" };
    rerenderResults((root) => $$("[data-results-tab]", root).find((btn) => btn.dataset.resultsTab === next) || (focus ? root : null));
  }

  /** `flown`: what a freecam flight reported at its end. A Save-Game run has none. */
  function showRunCard(zip, flown = null) {
    const card = $("#runCard");
    if (!card) return;
    completedZip = String(zip);
    completedFlight = Boolean(flown);
    const run = runByZip(completedZip);
    $("#runCardTitle").textContent = !flown || flown.ok ? "Run completed" : "Flight not complete";
    $("#runCardRun").textContent = flown ? `Freecam results ZIP${flown.zips.length > 1 ? ` (${flown.zips.length} made, this is the last one)` : ""}` : run ? runOptionLabel(run) : "";
    const file = $("#runCardFile");
    file.textContent = fileName(completedZip);
    file.title = cleanPath(completedZip);
    card.classList.remove("hidden");
  }

  async function viewCompletedRun() {
    await refreshState();
    const run = runByZip(completedZip);
    selectedRunId = run ? run.id : null;
    resultsTab = completedFlight ? "freecam" : "savegame";
    resultsMode = "runs";
    lastKitKeyForTab = activeKitKey();
    current = "results";
    renderAll();
    const root = $("#viewRoot");
    if (root) root.scrollTop = 0;
  }

  // Rank and delta always use Avg FPS, whatever column the table is sorted by.
  function rankRuns(runs) {
    const rated = runs.filter((run) => toNum(run.avgFps) !== null).sort((a, b) =>
      toNum(b.avgFps) - toNum(a.avgFps)
      || (toNum(b.low1Fps) ?? 0) - (toNum(a.low1Fps) ?? 0)
      || (runTime(b) ?? 0) - (runTime(a) ?? 0));
    return { top: rated[0] || null, ranks: new Map(rated.map((run, index) => [run.id, index + 1])) };
  }

  // Runs without a value for the sorted column stay at the bottom in both directions.
  function sortRuns(runs, ranks) {
    const { key, dir } = rankSort;
    const sign = dir === "asc" ? 1 : -1;
    const rankOf = (run) => ranks.get(run.id) ?? runs.length + 1;
    return runs.map((run, index) => ({ run, index, value: key === "date" ? runTime(run) : toNum(run[key]) }))
      .sort((a, b) => {
        if ((a.value === null) !== (b.value === null)) return a.value === null ? 1 : -1;
        const order = a.value === null ? 0 : sign * (a.value - b.value);
        return order || rankOf(a.run) - rankOf(b.run) || b.index - a.index;
      })
      .map((entry) => entry.run);
  }

  function rankDelta(run, top) {
    const avg = toNum(run.avgFps);
    const best = top ? toNum(top.avgFps) : null;
    if (avg === null || best === null) return "-";
    if (run.id === top.id) return `<span class="rank-base">Baseline</span>`;
    const percent = best > 0 ? `${signedDecimal(((avg - best) / best) * 100)}%` : "-";
    return `${percent}<div class="rank-sub">${signedDecimal(avg - best)} FPS</div>`;
  }

  function renderRunDetailActions(run) {
    const exportAttrs = run.hasPng ? `title="Export the results screen of this run"` : `disabled title="This run has no results_screen.png"`;
    return `<div class="run-detail-actions">
        <button class="btn btn-sm" data-run-zip="${esc(run.id)}" ${zipButtonAttrs(run, "Open ZIP")}>Open ZIP</button>
        <button class="btn btn-sm" data-run-folder="${esc(run.id)}" ${run.zip_path ? `title="${esc(`Show in folder: ${run.zip_path}`)}"` : `title="Open active kit zips folder"`}>Open Results Folder</button>
        <button class="btn btn-sm btn-primary" data-run-export="${esc(run.id)}" ${exportAttrs}>Export PNG</button>
      </div>`;
  }

  const ALL_PASSES = "All Passes";

  function runPassRows(run) {
    const res = ((run && run.screen) || {}).results || {};
    return [].concat(res["Per-Pass Breakdown"] || []).filter((row) => row && typeof row === "object");
  }

  function uniquePassIds(rows) {
    const ids = [];
    const seen = new Set();
    rows.forEach((row) => {
      const id = String(row.pass ?? "").trim();
      if (id && !seen.has(id)) { seen.add(id); ids.push(id); }
    });
    return ids;
  }

  function runPassIds(run) {
    return uniquePassIds(runPassRows(run));
  }

  function passIdsForRuns(runs) {
    const ids = [];
    const seen = new Set();
    (runs || []).forEach((run) => {
      runPassIds(run).forEach((id) => {
        if (!seen.has(id)) { seen.add(id); ids.push(id); }
      });
    });
    return ids;
  }

  // Only finished runs of the same kit, console and system share a ranking. Linux runs go through Proton and are measured by another tool.
  function renderRanking(runs, selected) {
    const groups = new Map();
    for (const run of newestFirst(runs)) {
      const entry = kitEntry(run);
      if (!entry.usable) continue;
      if (!groups.has(entry.group)) groups.set(entry.group, { title: entry.groupTitle, runs: [] });
      groups.get(entry.group).runs.push(run);
    }
    return [...groups.values()].map((group, index) => renderRankTable(group.runs, selected, `rankingCard${index || ""}`, group.title)).join("")
      || `<div class="glass-card empty-state">No finished Activity Kit runs to rank yet.</div>`;
  }

  function renderRankTable(runs, selected, cardId, title) {
    const { top, ranks } = rankRuns(runs);
    const sortHead = (key, prefix = "") => {
      const col = RANK_COLUMNS[key];
      const active = rankSort.key === key;
      const ascending = active && rankSort.dir === "asc";
      const aria = active ? ` aria-sort="${ascending ? "ascending" : "descending"}"` : "";
      return `<th class="${key === "date" ? "" : "num"}"${aria}>${prefix}<button class="sort-btn" data-rank-sort="${key}" title="${esc(`${col.hint} Click to sort.`)}">${esc(col.label)}<span class="sort-arrow" aria-hidden="true">${ascending ? "&#9650;" : "&#9660;"}</span></button></th>`;
    };
    const rows = sortRuns(runs, ranks).map((run) => {
      const rank = ranks.get(run.id);
      const frameTime = toNum(run.frameTimeMs) === null ? "-" : `${run.frameTimeDerived ? "~" : ""}${oneDecimal(run.frameTimeMs)}`;
      return `<tr class="rank-row ${run.id === selected.id ? "selected" : ""}" data-run-row="${esc(run.id)}">
              <td class="rank-no mono ${rank === 1 ? "first" : ""}">${rank ? `#${rank}` : "-"}</td>
              <td class="rank-build" title="${esc(run.label)}"><strong>${esc(run.build || run.label)}</strong><div class="rank-sub mono">${esc(runRefText(run) || run.label)}</div></td>
              <td class="num mono rank-avg">${esc(oneDecimal(run.avgFps))}</td>
              <td class="num mono">${esc(oneDecimal(run.low1Fps))}</td>
              <td class="num mono">${esc(oneDecimal(run.low01Fps))}</td>
              <td class="num mono">${esc(frameTime)}</td>
              <td class="num mono">${rankDelta(run, top)}</td>
              <td>${runStatusPill(run)}<div class="rank-sub mono">${esc(runDateText(run) || "no date")}</div>${heapRetryRankNote(run)}</td>
              <td class="row-actions" data-run-actions>
                <button class="btn btn-sm" data-run-zip="${esc(run.id)}" ${zipButtonAttrs(run, "Open ZIP")}>Open ZIP</button>
                <button class="icon-btn" data-run-folder="${esc(run.id)}" aria-label="Show ZIP in folder" ${zipButtonAttrs(run, "Show in folder")}>${FOLDER_ICON}</button>
              </td>
            </tr>`;
    }).join("");
    return `<div class="glass-card rank-card" id="${cardId}">
        <h2 class="card-title">${esc(title)}</h2>
        <p class="card-sub">Ranked by Avg FPS. Delta is the Avg FPS difference from run #1. Click a row to open that run.</p>
        <div class="table-wrap rank-wrap"><table class="rank-table">
          <thead><tr><th>Rank</th><th>Build / Commit</th>${sortHead("avgFps")}${sortHead("low1Fps")}${sortHead("low01Fps")}${sortHead("frameTimeMs")}<th class="num" title="Avg FPS difference from run #1">Delta vs #1</th>${sortHead("date", "Status / ")}<th></th></tr></thead>
          <tbody>${rows}</tbody>
        </table></div>
      </div>`;
  }

  function renderRunRow(run, index, isNewest, passNames, activePass) {
    const open = run.id === selectedRunId;
    const detailId = `runRowDetail-${index}`;
    const name = run.build || run.label || "Run";
    const ref = runRefText(run);
    const date = runDateText(run);
    const title = [name, ref, isLinuxRun(run) ? "Linux" : "", run.profile, run.kit, date].filter(Boolean).join(DOT);
    return `<div class="run-row ${open ? "open" : ""}" role="listitem">
      <div class="run-row-line"><button class="run-row-head" type="button" data-run-toggle="${esc(run.id)}" aria-expanded="${open}" aria-controls="${detailId}" title="${esc(title)}">
        <span class="run-cell run-cell-build"><span class="run-cell-name"><strong>${esc(name)}</strong>${linuxPill(run)}${comparePill(run.id)}</span>${ref || run.profile ? `<span class="run-cell-sub mono">${esc([ref, run.profile].filter(Boolean).join(DOT))}</span>` : ""}</span>
        <span class="run-cell run-cell-date mono">${esc(date || "-")}</span>
        <span class="run-cell run-cell-status">${runStatusPill(run)}</span>
        <span class="run-cell run-cell-num mono"><span class="run-cell-k">Avg FPS</span>${esc(oneDecimal(run.avgFps))}</span>
        <span class="run-cell run-cell-num mono"><span class="run-cell-k">1% Low</span>${esc(oneDecimal(run.low1Fps))}</span>
        <span class="run-cell run-cell-chev" aria-hidden="true">&#9662;</span>
      </button>${comparePickButton(kitEntry(run))}</div>
      ${open ? `<div class="run-row-detail" id="${detailId}" role="region" aria-label="${esc(`Expanded details for ${name}`)}">
        ${outcomeReasonHtml(run)}
        ${renderRunDetail(run, isNewest, passNames, activePass)}
        ${renderRunDetailActions(run)}
      </div>` : ""}
    </div>`;
  }

  function failedRunRowId(row, index) {
    return `failed:${row && row.name ? row.name : index}`;
  }

  function renderFailedRow(row, index) {
    const id = failedRunRowId(row, index);
    const open = selectedRunId === id;
    const detailId = `failedRowDetail-${index}`;
    const name = row.build || row.name || "Failed run";
    const version = row.version || row.commit || "";
    const date = (row.date || row.started_utc) ? runDateText(row) : "";
    const badge = outcomePill(row, row.status || "-", badgeClass(row.status));
    const title = [name, version, row.failureKind, row.reason].filter(Boolean).join(DOT);
    return `<div class="run-row run-row-failed ${open ? "open" : ""}" role="listitem">
      <div class="run-row-line"><button class="run-row-head" type="button" data-run-toggle="${esc(id)}" aria-expanded="${open}" aria-controls="${detailId}" title="${esc(title)}">
        <span class="run-cell run-cell-build"><strong>${esc(name)}</strong>${version ? `<span class="run-cell-sub mono">${esc(version)}</span>` : ""}</span>
        <span class="run-cell run-cell-date mono">${esc(date || "-")}</span>
        <span class="run-cell run-cell-status">${badge}</span>
        <span class="run-cell run-cell-num mono"><span class="run-cell-k">Avg FPS</span>-</span>
        <span class="run-cell run-cell-num mono"><span class="run-cell-k">1% Low</span>-</span>
        <span class="run-cell run-cell-chev" aria-hidden="true">&#9662;</span>
      </button><span></span></div>
      ${open ? `<div class="run-row-detail" id="${detailId}" role="region" aria-label="${esc(`Expanded details for ${name}`)}">
        ${outcomeReasonHtml(row)}
        <div class="glass-card failed-run-card">
          <div class="section-head" style="justify-content:space-between;">
            <div><h2>${esc(row.name || name)}</h2><span class="hint">${esc(row.path || "")}</span></div>
            <div class="run-head-side">${heapRetryNotice(row)}${badge}</div>
          </div>
          <div class="kv-list">
            <div class="kv"><span class="k">Failure</span><span class="v">${esc(row.failureKind || "-")}</span></div>
            <div class="kv"><span class="k">Status</span><span class="v">${esc(row.status || "-")}</span></div>
            <div class="kv"><span class="k">TDR / Crash Codes</span><span class="v">${esc(row.codes || "-")}</span></div>
            <div class="kv"><span class="k">Reason</span><span class="v">${esc(row.reason || "-")}</span></div>
          </div>
          <div class="run-detail-actions"><button class="btn btn-sm" data-failed-open="${esc(row.name)}">Open Log Folder</button></div>
        </div>
      </div>` : ""}
    </div>`;
  }

  function renderSavegameResults(runs, failed, data) {
    const orderedRuns = newestFirst(runs);
    const orderedFailed = failed.slice().sort((a, b) => String(b.name || "").localeCompare(String(a.name || "")));
    const passNames = passIdsForRuns(runs);
    const openRun = runs.find((run) => run.id === selectedRunId) || null;
    if (openRun) {
      if (passFilterRunId !== openRun.id) {
        passFilterRunId = openRun.id;
        if (!runPassIds(openRun).includes(selectedPass)) selectedPass = ALL_PASSES;
      }
    }
    if (selectedPass !== ALL_PASSES && !passNames.includes(selectedPass)) selectedPass = ALL_PASSES;
    const activePass = selectedPass;
    const newest = orderedRuns[0] || null;
    const defaultRunForList = defaultRun(runs);
    const staleNotice = newest && newest.zip_path && !runHasData(newest) && (!openRun || openRun.id !== newest.id)
      ? (openRun
        ? `Newest imported run (${newest.label}) has no benchmark results screen; showing ${openRun.label}.`
        : `Newest imported run (${newest.label}) has no benchmark results screen.`)
      : "";
    const broken = runs.filter((item) => !runHasData(item));
    const brokenNotice = broken.length
      ? `Warning: ${broken.map((item) => `${item.label || "run"} (${item.status || "no readable results"})`).join(", ")} could not be read, so it contributes no results.`
      : "";
    const notices = `${staleNotice ? `<div class="glass-card inline-notice" role="status">${esc(staleNotice)}</div>` : ""}
      ${brokenNotice ? `<div class="glass-card inline-notice" role="alert">${esc(brokenNotice)}</div>` : ""}`;
    if (resultsMode === "compare") return renderCompare("savegame", runs.map(kitEntry));
    if (resultsMode === "ranking") {
      return runs.length ? `${notices}${renderRanking(runs, openRun || defaultRunForList)}${renderKitHistory(data.history || [], passNames, activePass)}`
        : `<div class="glass-card empty-state">No Activity Kit runs to rank yet.</div>`;
    }
    if (!orderedRuns.length && !orderedFailed.length) {
      return `<div class="glass-card empty-state">No Activity Kit runs yet. Pick a build on the Benchmarks page and run it with the Activity Kit.</div>`;
    }
    const hasResult = (run) => toNum(run.avgFps) !== null;
    const shownRuns = orderedRuns.filter((run) => (resultsFilter.failed || hasResult(run) || run.id === selectedRunId) && matchesFilter([run.build, run.label, runRefText(run), run.kit], run.profile));
    const shownFailed = resultsFilter.failed ? orderedFailed.filter((row) => matchesFilter([row.build, row.name, row.version], "")) : [];
    const runRows = shownRuns.map((run, index) =>
      renderRunRow(run, index, Boolean(defaultRunForList && run.id === defaultRunForList.id), passNames, activePass)).join("");
    const failedRows = shownFailed.map((row, index) => renderFailedRow(row, shownRuns.length + index)).join("");
    return `${notices}
      ${renderResultsFilter(orderedRuns.map((run) => run.profile), orderedFailed.length + orderedRuns.filter((run) => !hasResult(run)).length)}
      ${runRows || failedRows ? `<div class="glass-card results-list-card" role="list">${runRows}${failedRows}</div>` : NOTHING_SHOWN}`;
  }

  function renderKitHistory(history, passNames, activePass) {
    if (!history.length) return "";
    const visible = history.filter((h) => activePass === ALL_PASSES || String(h.pass ?? "").trim() === activePass);
    const passFilter = passNames.length ? `<div class="results-pass-filter">
        <span class="field-label">Pass</span>
        <div class="results-tabs">${[ALL_PASSES, ...passNames].map((name) =>
          `<button class="tab-btn ${activePass === name ? "active" : ""}" data-result-tab="${esc(name)}">${esc(name)}</button>`).join("")}</div>
      </div>` : "";
    return `<div class="glass-card">
        <h2 class="card-title">All passes</h2>
        ${passFilter}
        <div class="table-wrap"><table>
          <thead><tr><th>Result</th><th>Scope</th><th>Pass</th><th>Status</th><th>Gate</th><th>Capture FPS</th><th>Game FPS</th><th>P99 ms</th><th>RAM MiB</th></tr></thead>
          <tbody>${visible.length ? visible.slice().reverse().map((h) => `<tr>
            <td>${esc(h.label)}${linuxPill(h)}</td><td>${esc(h.scope)}</td><td>${esc(h.pass)}</td><td>${pill(h.status)}</td>
            <td>${pill(h.gateOverall || "-")}</td>
            <td class="mono">${esc(h.capture ?? "-")}</td><td class="mono">${esc(h.game ?? "-")}</td>
            <td class="mono">${esc(h.p99 ?? "-")}</td><td class="mono">${esc(h.ram ?? "-")}</td></tr>`).join("") : `<tr><td colspan="9" class="empty-state">No pass rows for this selection.</td></tr>`}</tbody>
        </table></div>
      </div>`;
  }

  // ------------------------------------------------- results: filter
  const NOTHING_SHOWN = `<div class="glass-card empty-state">Nothing matches the filter.</div>`;

  function matchesFilter(texts, consoleName) {
    const wanted = resultsFilter.text.trim().toLowerCase();
    return (!wanted || texts.some((text) => String(text || "").toLowerCase().includes(wanted)))
      && (!resultsFilter.console || consoleName === resultsFilter.console);
  }

  function renderResultsFilter(consoleNames, failedCount) {
    const names = [...new Set(consoleNames.filter(Boolean))].sort();
    return `<div class="results-filter">
        <input type="search" id="resultsSearch" class="results-search" placeholder="Search builds" aria-label="Search builds" value="${esc(resultsFilter.text)}">
        ${names.length > 1 ? selectHtml("resultsConsole", [{ value: "", label: "All consoles" }, ...names], resultsFilter.console) : ""}
        ${failedCount ? `<label class="results-check"><input type="checkbox" id="resultsFailed" ${resultsFilter.failed ? "checked" : ""}> Show ${failedCount} without a result</label>` : ""}
      </div>`;
  }

  // ------------------------------------------------- results: two runs side by side
  // A flight and a kit run in the same words. `group`: only runs with the same one may be compared.
  /** Why a build did not run with the console's settings, or nothing. A check without an answer is no failure. */
  function settingsFailure(parity) {
    if (/^(fail|reject)/i.test(String(parity?.status || ""))) {
      return [...new Set(String(parity.detail || "the check says FAIL").split("; ").map((part) => part.replace(/^shortcut_or_override: /, "")))].join("; ");
    }
    // The Activity Kit lists each value that was wrong, by pass.
    const wrong = [].concat(parity?.findings || []).flatMap((finding) => Object.entries((finding && finding.wrong) || {}).map(([key, value]) => `${key} (${value})`));
    return [...new Set(wrong)].join(", ");
  }

  /** The usable flights that were flown in one go with this one, itself included, in their order. */
  function seriesFlights(flight) {
    const id = flight.series?.id;
    if (!id) return [];
    return (freecam?.history || []).filter((one) => one.series?.id === id && one.comparable && Number.isFinite(one.measured?.fps))
      .sort((x, y) => x.series.index - y.series.index);
  }

  /** How far equal flights lie apart. Nothing with fewer than two. */
  function seriesSpread(flights) {
    if (flights.length < 2) return null;
    const about = (values) => {
      const sorted = values.filter(Number.isFinite).sort((x, y) => x - y);
      if (sorted.length < 2) return null;
      const middle = sorted.length / 2;
      const mean = sorted.reduce((sum, value) => sum + value, 0) / sorted.length;
      return { mean, median: sorted.length % 2 ? sorted[Math.floor(middle)] : (sorted[middle - 1] + sorted[middle]) / 2,
        min: sorted[0], max: sorted[sorted.length - 1], percent: mean > 0 ? ((sorted[sorted.length - 1] - sorted[0]) / mean) * 100 : 0 };
    };
    return { count: flights.length, avg: about(flights.map((one) => one.measured.fps)), low1: about(flights.map((one) => toNum(one.measured.low_1pct_fps))) };
  }

  function seriesHtml(flight) {
    if (!flight.series) return "";
    const spread = seriesSpread(seriesFlights(flight));
    const place = `Flight ${flight.series.index} of ${flight.series.count}`;
    if (!spread) return `<div class="hint">${place} in one go. The spread shows when two of them have a result.</div>`;
    const line = (label, one) => one ? `<div class="kv"><span class="k">${label}</span><span class="v">mean ${oneDecimal(one.mean)}, median ${oneDecimal(one.median)}, from ${oneDecimal(one.min)} to ${oneDecimal(one.max)} FPS (spread ${oneDecimal(one.percent)}%)</span></div>` : "";
    return `<details class="flight-findings" open><summary>${place}, ${spread.count} with a result</summary>${line("Average FPS", spread.avg)}${line("1% low", spread.low1)}</details>`;
  }

  /** The settings that the two builds said they ran with, where they differ. */
  function settingsDiffHtml(a, b) {
    const missing = [a.settings ? "" : "A", b.settings ? "" : "B"].filter(Boolean).join(" and ");
    if (missing) return `<div class="glass-card"><h2 class="card-title">Settings</h2><div class="hint">There is no record of the settings that ${missing} ran with, so they cannot be compared one by one.</div></div>`;
    const keys = [...new Set([...Object.keys(a.settings), ...Object.keys(b.settings)])].sort();
    const both = keys.filter((key) => key in a.settings && key in b.settings);
    const differ = both.filter((key) => a.settings[key] !== b.settings[key]);
    const single = keys.filter((key) => !both.includes(key));
    const row = (key) => `<tr><td class="mono">${esc(key)}</td><td class="mono">${esc(a.settings[key] ?? "not reported")}</td><td class="mono">${esc(b.settings[key] ?? "not reported")}</td></tr>`;
    const table = (rows) => `<div class="table-wrap"><table class="cmp-table"><thead><tr><th>Setting</th><th>A</th><th>B</th></tr></thead><tbody>${rows.map(row).join("")}</tbody></table></div>`;
    const same = both.length - differ.length;
    return `<div class="glass-card"><h2 class="card-title">Settings</h2>
        <div class="hint">${!both.length ? "The two builds report no setting in common." : differ.length ? `${differ.length} of ${both.length} settings that both report differ.` : `All ${same} settings that both report are the same.`}</div>
        ${differ.length ? table(differ) : ""}
        ${single.length ? `<details class="flight-findings"><summary>Reported by only one of them: ${single.length}</summary>${table(single)}</details>` : ""}</div>`;
  }

  function flightEntry(flight) {
    const report = flight.measured || {};
    const group = flightGroup(flight);
    const heap = flight.nvidia_heap?.active_mb;
    return {
      id: flightRowId(flight), name: flight.build || flight.slug || "Flight", version: [flight.version, flight.ref].filter(Boolean).join(" ") || flight.slug || "",
      date: flightDateShort(flight.started_utc), time: Date.parse(flight.started_utc || "") || 0, console: flight.console_label || flight.console || "",
      group: group.key, groupTitle: group.title, usable: Boolean(flight.comparable) && Number.isFinite(report.fps), busy: flight.background?.busy === true,
      unchecked: !flight.background, settingsFail: settingsFailure(flight.check?.parity), fidelity: flight.fidelity?.score,
      facts: { Track: flightTrack(flight), Console: flight.console_label || flight.console, "Frame rate cap": flight.fps_cap, Rules: flight.rules || "before 23 Dec 2026",
        "Flight program": flight.backend || `VIrage ${flight.virage_version || flight.tool?.version || "unknown"}` },
      soft: { "Shader heap": heap ? `${heap} MB` : "Windows default" },
      settings: flight.settings || null, spread: seriesSpread(seriesFlights(flight)),
      avg: toNum(report.fps), low1: toNum(report.low_1pct_fps), p99: toNum(report.p99_ms),
      more: { low01: toNum(flight.quality?.low_01pct_fps), stutter: toNum(flight.quality?.stutter_pct), ram: toNum(flight.quality?.ram_peak_mb), vram: toNum(flight.quality?.vram_peak_mb) },
      parts: (report.passes || []).map((pass) => ({ key: `${pass.index}|${pass.name}`, label: zoneLabel(pass), avg: toNum(pass.fps), low1: toNum(pass.low_1pct_fps),
        busy: (flight.background?.zones || []).some((zone) => zone.index === pass.index && zone.busy_seconds > 0) })),
    };
  }

  function kitEntry(run) {
    const platform = isLinuxRun(run) ? "Linux" : "Windows";
    const code = outcomeInfo(run)?.code;
    const heap = toNum(run.applied_nvidia_heap_mb);
    return {
      id: run.id, name: run.build || run.label || "Run", version: runRefText(run), date: runDateText(run), time: runTime(run) ?? 0, console: run.profile || "",
      group: `${platform}|${run.kit || ""}|${run.profile || ""}`, groupTitle: [run.kit, run.profile, platform].filter(Boolean).join(DOT),
      usable: toNum(run.avgFps) !== null && !["failed", "cancelled", "watchdog", "no_frames"].includes(code), busy: false,
      unchecked: true, settingsFail: settingsFailure(run.gateReceipt?.parity),
      facts: { Kit: run.kit, Console: run.profile, System: platform }, soft: heap ? { "Shader heap": `${heap} MB` } : {},
      avg: toNum(run.avgFps), low1: toNum(run.low1Fps), p99: run.frameTimeDerived ? null : toNum(run.frameTimeMs),
      parts: runPassRows(run).map((row) => ({ key: String(row.pass ?? "").trim(), label: String(row.pass ?? ""), avg: toNum(row.avgFps), low1: toNum(row.low1Fps), busy: false })),
    };
  }

  /** Runs that nobody chose: the newest one, and the newest of another build that may be compared with it. */
  function comparePair(kit, entries) {
    const usable = entries.filter((entry) => entry.usable).sort((x, y) => y.time - x.time);
    const picks = comparePicks[kit];
    const find = (id) => usable.find((entry) => entry.id === id) || null;
    const partner = (one) => one && (usable.find((entry) => entry.id !== one.id && entry.group === one.group && entry.name !== one.name)
      || usable.find((entry) => entry.id !== one.id && entry.group === one.group)) || null;
    let a = find(picks.a);
    let b = find(picks.b);
    if (!a && !b) {
      b = usable.find((entry) => partner(entry)) || null;
      a = partner(b);
    } else if (!a) a = partner(b);
    else if (!b) b = partner(a);
    return { a, b, usable };
  }

  function comparePill(id) {
    const picks = comparePicks[resultsTab === "freecam" ? "freecam" : "savegame"];
    const letter = picks.a === id ? "A" : picks.b === id ? "B" : "";
    return letter ? `<span class="cmp-letter cmp-${letter.toLowerCase()}">${letter}</span>` : "";
  }

  function comparePickButton(entry) {
    if (!entry.usable) return "<span></span>";
    const picks = comparePicks[resultsTab === "freecam" ? "freecam" : "savegame"];
    const picked = picks.a === entry.id || picks.b === entry.id;
    const label = picked ? "Picked" : picks.a ? "Compare with A" : "Compare";
    return `<button class="btn btn-sm run-compare" type="button" data-compare-pick="${esc(entry.id)}" aria-pressed="${picked}" title="${picked ? "Take it out of the comparison" : picks.a ? "Open the comparison with A" : "Pick this as A, then pick another one"}">${label}</button>`;
  }

  /** Percent that `b` differs from `a`. */
  const percentOff = (a, b) => (a === null || b === null || a <= 0 ? null : ((b - a) / a) * 100);

  function deltaHtml(a, b, lowerIsBetter = false) {
    const percent = percentOff(a, b);
    if (percent === null) return `<span class="cmp-delta">-</span>`;
    const text = signedDecimal(percent);
    const better = lowerIsBetter ? percent < 0 : percent > 0;
    return `<span class="cmp-delta ${text === "0.0" ? "" : better ? "better" : "worse"}">${text}%</span>`;
  }

  function compareVerdict(a, b) {
    const different = Object.keys(a.facts).filter((key) => String(a.facts[key] ?? "") !== String(b.facts[key] ?? ""))
      .map((key) => `${key}: ${a.facts[key] || "unknown"} and ${b.facts[key] || "unknown"}`);
    if (a.group !== b.group) return { fair: false, cls: "bad", title: "These two cannot be compared", notes: different };
    const notes = [...new Set([...Object.keys(a.soft), ...Object.keys(b.soft)])].filter((key) => a.soft[key] !== b.soft[key])
      .map((key) => `${key}: ${a.soft[key] || "unknown"} and ${b.soft[key] || "unknown"}`);
    for (const [letter, one] of [["A", a], ["B", b]]) {
      if (one.settingsFail) notes.push(`${letter} did not run with the console settings${Number.isFinite(one.fidelity) ? ` (fidelity ${one.fidelity} of 100)` : ""}: ${one.settingsFail}`);
      if (one.busy) notes.push(`Other programs loaded the PC during ${letter}. Fly it again to be sure.`);
    }
    const apart = percentOff(a.avg, b.avg);
    const spread = Math.max(a.spread?.avg?.percent ?? -1, b.spread?.avg?.percent ?? -1);
    if (apart !== null && spread >= 0 && Math.abs(apart) <= spread) notes.push(`The difference in average FPS (${Math.abs(apart).toFixed(1)}%) is not larger than the spread between repeated flights (${spread.toFixed(1)}%), so it may be chance.`);
    const unchecked = [a.unchecked ? "A" : "", b.unchecked ? "B" : ""].filter(Boolean).join(" and ");
    return { fair: true, cls: notes.length ? "warn" : "good", title: notes.length ? "Comparable, but look at this first" : "Fair comparison", notes, unchecked };
  }

  function compareSentence(a, b) {
    const avg = percentOff(a.avg, b.avg);
    const low = percentOff(a.low1, b.low1);
    const [nameA, nameB] = a.name === b.name ? [`${a.name} (A)`, `${b.name} (B)`] : [a.name, b.name];
    const words = (percent, more, less) => `${Math.abs(percent).toFixed(1)}% ${percent > 0 ? more : less}`;
    const first = avg === null ? "" : Math.abs(avg) < 0.05 ? `${nameB} is as fast as ${nameA}` : `${nameB} is ${words(avg, "faster", "slower")} than ${nameA}`;
    return first && low !== null && Math.abs(low) >= 0.05 ? `${first}. Its 1% low is ${words(low, "higher", "lower")}.` : first && `${first}.`;
  }

  function compareSelect(kit, side, entries, chosen, other) {
    const option = (entry) => `<option value="${esc(entry.id)}" ${chosen && entry.id === chosen.id ? "selected" : ""} ${other && entry.id === other.id ? "disabled" : ""}>${esc([entry.name, `${oneDecimal(entry.avg)} FPS`, entry.console, entry.date.slice(5), entry.version !== entry.name ? entry.version : ""].filter(Boolean).join(DOT))}</option>`;
    const groups = new Map();
    entries.forEach((entry) => { if (!groups.has(entry.group)) groups.set(entry.group, { title: entry.groupTitle, entries: [] }); groups.get(entry.group).entries.push(entry); });
    return `<div class="cmp-pick"><label class="cmp-letter cmp-${side}" for="compare-${side}">${side.toUpperCase()}</label>
      <div class="select-wrap"><select id="compare-${side}" data-compare-side="${side}" data-compare-kit="${kit}">
        ${[...groups.values()].map((group) => `<optgroup label="${esc(group.title)}">${group.entries.map(option).join("")}</optgroup>`).join("")}</select>
        <svg class="chevron" viewBox="0 0 24 24" aria-hidden="true"><path d="m7 9 5 5 5-5" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg></div></div>`;
  }

  function renderCompare(kit, entries) {
    const { a, b, usable } = comparePair(kit, entries);
    if (usable.length < 2) return `<div class="glass-card empty-state">A comparison needs two finished results. There ${usable.length === 1 ? "is one" : "are none"} so far.</div>`;
    // One was picked and nothing fits it: the other side is free to choose.
    const one = a || usable.find((entry) => entry.id !== b?.id);
    const two = b || usable.find((entry) => entry.id !== one.id);
    const verdict = compareVerdict(one, two);
    const picker = `<div class="glass-card cmp-picker">${compareSelect(kit, "a", usable, one, two)}
        <button class="btn btn-sm" type="button" id="compareSwap" title="Swap A and B">Swap</button>${compareSelect(kit, "b", usable, two, one)}</div>`;
    const banner = `<div class="glass-card cmp-verdict ${verdict.cls}" role="status"><strong>${esc(verdict.title)}</strong>
        ${verdict.notes.length ? `<ul>${verdict.notes.map((note) => `<li>${esc(note)}</li>`).join("")}</ul>` : `<span>${esc(one.groupTitle)}</span>`}
        ${verdict.unchecked ? `<span class="cmp-unchecked">The load of other programs was not recorded for ${verdict.unchecked}.</span>` : ""}</div>`;
    if (!verdict.fair) return `${picker}${banner}`;
    const tile = (label, valueA, valueB, format, lowerIsBetter) => `<div class="cmp-tile"><div class="k">${esc(label)}</div>
        <div class="cmp-values"><span class="cmp-letter cmp-a">A</span><span class="mono">${format(valueA)}</span><span class="cmp-letter cmp-b">B</span><span class="mono">${format(valueB)}</span></div>
        ${deltaHtml(valueA, valueB, lowerIsBetter)}</div>`;
    // Only what both flights recorded: those of older versions do not have these.
    const gb = (mb) => (mb === null ? "-" : `${(mb / 1024).toFixed(1)} GB`);
    const extra = [["0.1% low FPS", "low01", oneDecimal, false], ["Time in stutters (%, lower is better)", "stutter", (value) => value.toFixed(2), true], ["Most RAM (lower is better)", "ram", gb, true], ["Most video memory (lower is better)", "vram", gb, true]]
      .filter(([, key]) => Number.isFinite(one.more?.[key]) && Number.isFinite(two.more?.[key]))
      .map(([label, key, format, lower]) => tile(label, one.more[key], two.more[key], format, lower)).join("");
    const partsB = new Map(two.parts.map((part) => [part.key, part]));
    const shared = one.parts.filter((part) => partsB.has(part.key)).map((part) => [part, partsB.get(part.key)]);
    const top = Math.max(1, ...shared.flatMap(([x, y]) => [x.avg || 0, y.avg || 0]));
    const bar = (value, side) => `<div class="cmp-bar"><span class="fps-track"><i class="cmp-fill-${side}" style="width:${value === null ? 0 : Math.max(1, (value / top) * 100).toFixed(1)}%"></i></span><span class="mono">${oneDecimal(value)}</span></div>`;
    const rows = shared.map(([x, y]) => `<tr><td>${esc(x.label)}${x.busy || y.busy ? `<div class="rank-sub cmp-busy">PC was busy (${[x.busy ? "A" : "", y.busy ? "B" : ""].filter(Boolean).join(", ")})</div>` : ""}</td>
        <td class="cmp-bars">${bar(x.avg, "a")}${bar(y.avg, "b")}</td><td class="num">${deltaHtml(x.avg, y.avg)}</td>
        <td class="num mono">${oneDecimal(x.low1)}<br>${oneDecimal(y.low1)}</td><td class="num">${deltaHtml(x.low1, y.low1)}</td></tr>`).join("");
    const table = shared.length ? `<div class="glass-card"><h2 class="card-title">${kit === "freecam" ? "By zone" : "By pass"}</h2>
        <div class="table-wrap"><table class="cmp-table"><thead><tr><th>${kit === "freecam" ? "Zone" : "Pass"}</th><th>Average FPS</th><th class="num">B vs A</th><th class="num">1% low</th><th class="num">B vs A</th></tr></thead><tbody>${rows}</tbody></table></div></div>` : "";
    return `${picker}${banner}
      <div class="glass-card"><p class="cmp-sentence">${esc(compareSentence(one, two))}</p>
        <div class="cmp-tiles">${tile("Average FPS", one.avg, two.avg, oneDecimal)}${tile("1% low FPS", one.low1, two.low1, oneDecimal)}${tile("P99 frame time (ms, lower is better)", one.p99, two.p99, oneDecimal, true)}${extra}</div></div>
      ${kit === "freecam" ? settingsDiffHtml(one, two) : ""}${table}`;
  }

  function flightRowId(flight) {
    return flight.dir || `${flight.slug || flight.build || "flight"}|${flight.started_utc || ""}|${flight.console || ""}|${flight.fps_cap || ""}`;
  }

  function flightDateShort(value) {
    const date = new Date(value);
    if (Number.isNaN(date.getTime())) return String(value || "");
    const two = (n) => String(n).padStart(2, "0");
    return `${date.getFullYear()}-${two(date.getMonth() + 1)}-${two(date.getDate())} ${two(date.getHours())}:${two(date.getMinutes())}`;
  }

  function renderFlightRow(flight, index) {
    const id = flightRowId(flight);
    const open = selectedRunId === id;
    const detailId = `flightRowDetail-${index}`;
    const report = flight.measured || flight.warmup || {};
    const name = flight.build || flight.slug || "Flight";
    const version = [flight.version, flight.ref].filter(Boolean).join(" ") || (flight.slug && flight.slug !== name ? flight.slug : "");
    const sub = [version, flight.console_label || flight.console, flight.fps_cap && flight.fps_cap !== 240 ? `cap ${flight.fps_cap}` : ""].filter(Boolean).join(DOT);
    const dateShort = flightDateShort(flight.started_utc);
    const fullDate = flightDate(flight.started_utc);
    const badge = flightStatusPill(flight);
    const title = [name, version, flight.console_label || flight.console, `cap ${flight.fps_cap}`, flightTrack(flight), fullDate].filter(Boolean).join(DOT);
    return `<div class="run-row ${open ? "open" : ""}" role="listitem">
      <div class="run-row-line"><button class="run-row-head" type="button" data-run-toggle="${esc(id)}" aria-expanded="${open}" aria-controls="${detailId}" title="${esc(title)}">
        <span class="run-cell run-cell-build"><span class="run-cell-name"><strong>${esc(name)}</strong>${comparePill(id)}</span>${sub ? `<span class="run-cell-sub mono">${esc(sub)}</span>` : ""}</span>
        <span class="run-cell run-cell-date mono" title="${esc(fullDate)}">${esc(dateShort || "-")}</span>
        <span class="run-cell run-cell-status">${badge}</span>
        <span class="run-cell run-cell-num mono"><span class="run-cell-k">Avg FPS</span>${esc(fpsText(report.fps))}</span>
        <span class="run-cell run-cell-num mono"><span class="run-cell-k">1% Low</span>${esc(fpsText(report.low_1pct_fps))}</span>
        <span class="run-cell run-cell-chev" aria-hidden="true">&#9662;</span>
      </button>${comparePickButton(flightEntry(flight))}</div>
      ${open ? `<div class="run-row-detail" id="${detailId}" role="region" aria-label="${esc(`Expanded details for ${name}`)}">
        ${renderFlight(flight)}
      </div>` : ""}
    </div>`;
  }

  function renderFreecamResults(history) {
    if (!history.length) {
      return `<div class="glass-card empty-state">No freecam flights yet. Pick a build and run it with Freecam.</div>`;
    }
    if (resultsMode === "compare") return renderCompare("freecam", history.map(flightEntry));
    if (resultsMode === "ranking") return renderFreecamCompare(history) || `<div class="glass-card empty-state">No complete flights to rank yet.</div>`;
    const finished = (flight) => Number.isFinite(flight.measured?.fps) && !flight.cancelled && (flight.complete || flight.measured.contaminated === true);
    const id = selectedRunId;
    const shown = history.map((flight, index) => ({ flight, index })).filter(({ flight }) => (resultsFilter.failed || finished(flight) || flightRowId(flight) === id)
      && matchesFilter([flight.build, flight.slug, flight.version, flightTrack(flight)], flight.console_label || flight.console));
    // One block per track. The newest track is open, the older ones are closed.
    const groups = new Map();
    for (const row of shown) {
      const key = row.flight.track_group?.key || "";
      if (!groups.has(key)) groups.set(key, { label: flightTrack(row.flight), rows: [] });
      groups.get(key).rows.push(row);
    }
    const blocks = [...groups.entries()].map(([key, group], at) => {
      const open = openTracks.has(key) ? openTracks.get(key) : at === 0 || Boolean(resultsFilter.text) || group.rows.some(({ flight }) => flightRowId(flight) === id);
      return `<details class="glass-card results-list-card results-track" data-track="${esc(key)}" ${open ? "open" : ""}>
        <summary>${esc(group.label || "Unknown track")} <span class="tab-count">${group.rows.length}</span></summary>
        <div role="list">${group.rows.map(({ flight, index }) => renderFlightRow(flight, index)).join("")}</div></details>`;
    }).join("");
    return `${renderResultsFilter(history.map((flight) => flight.console_label || flight.console), history.filter((flight) => !finished(flight)).length)}${blocks || NOTHING_SHOWN}`;
  }

  const openTracks = new Map(); // tracks that a person opened or closed

  function renderResults() {
    const data = state.results || {};
    const runs = resultRuns();
    const failed = Array.isArray(state.failedRuns) ? state.failedRuns : [];
    const history = Array.isArray(freecam?.history) ? freecam.history : [];
    const kitKey = activeKitKey();
    if (resultsTab === null || kitKey !== lastKitKeyForTab) {
      resultsTab = kitKey === "freecam" ? "freecam" : "savegame";
      lastKitKeyForTab = kitKey;
    }
    const freeActive = resultsTab === "freecam";
    const tabButton = (key, label, count, active, id) =>
      `<button class="tab-btn ${active ? "active" : ""}" type="button" role="tab" id="${id}" aria-selected="${active}" aria-controls="resultsPanel" tabindex="${active ? "0" : "-1"}" data-results-tab="${key}">${esc(label)} <span class="tab-count">${count}</span></button>`;
    const modeButton = (key, label) => `<button class="tab-btn ${resultsMode === key ? "active" : ""}" type="button" aria-pressed="${resultsMode === key}" data-results-mode="${key}">${label}</button>`;
    const panel = freeActive ? renderFreecamResults(history) : renderSavegameResults(runs, failed, data);
    return `<div class="view results-view">
      <div class="results-head">
        <div class="results-tabs results-mode-tabs" role="tablist" aria-label="Results kit">
          ${tabButton("freecam", KIT_FREECAM_LABEL, history.length, freeActive, "resultsTabFreecam")}
          ${tabButton("savegame", KIT_ACTIVITY_LABEL, runs.length + failed.length, !freeActive, "resultsTabSavegame")}
        </div>
        <div class="results-tabs results-mode-tabs" role="group" aria-label="View">${modeButton("runs", "Runs")}${modeButton("compare", "Compare A/B")}${modeButton("ranking", "Ranking")}</div>
      </div>
      <div class="results-panel" id="resultsPanel" role="tabpanel" aria-labelledby="${freeActive ? "resultsTabFreecam" : "resultsTabSavegame"}">
        ${panel}
      </div>
    </div>`;
  }

  function renderRunDetail(run, isNewest, passNames, activePass) {
    const screen = run.screen || {};
    if (!Object.keys(screen).length) {
      const reason = run.zip_path
        ? "No results screen or pass summary could be read from this run's results file."
        : `${NO_ZIP} at ${run.importPath || "the imported path"}. It was moved or deleted, so this run has no metrics to show.`;
      return `<div class="glass-card">
        <div class="section-head"><h2>${esc(run.label || "Run")}</h2><div class="run-head-side">${heapRetryNotice(run)}${runStatusPill(run)}</div></div>
        <div class="empty-state">${esc(reason)}</div>
      </div>`;
    }
    const hint = [
      isNewest ? "Newest run" : "", run.kit, run.profile, runDateText(run),
      run.hasScreen ? "" : "built from the kit's pass summaries (no benchmark results screen)",
    ].filter(Boolean).join(DOT);
    const res = screen.results || {};
    const passes = runPassRows(run);
    const tabs = [ALL_PASSES, ...passNames].map((name) =>
      `<button class="tab-btn ${activePass === name ? "active" : ""}" data-result-tab="${esc(name)}">${esc(name)}</button>`).join("");
    const filteredPasses = passes.filter((p) => activePass === ALL_PASSES || String(p.pass ?? "").trim() === activePass);
    const emptyBreakdown = passes.length ? "No pass breakdown for this selection." : "No passes reported for this run.";
    const breakdown = filteredPasses.map((p) => `
      <div class="pass-row">
        <span class="p-name">${esc(p.pass)}</span>
        <span>avg ${esc(p.avgFps ?? "-")} FPS &nbsp; min ${esc(p.minFps ?? "-")} &nbsp; max ${esc(p.maxFps ?? "-")} &nbsp; 1% ${esc(p.low1Fps ?? "-")} &nbsp; 0.1% ${esc(p.low01Fps ?? "-")}</span>
        <span>${esc(p.frames ?? "-")} fr &nbsp; ${esc(p.timeSec ?? "-")}s &nbsp; ${esc(p.status ?? "")}</span>
      </div>`).join("") || `<div class="empty-state">${esc(emptyBreakdown)}</div>`;
    const strip = screen.integrityGateStrip || {};
    const keys = ["G1", "G2", "G3", "G4", "Item 5", "consoleValuesHeld"];
    const stripPills = keys.map((k) => {
      const raw = strip[k] ?? "-";
      const shown = displayGateStatus(k, raw);
      return pill(`${gateId(k)}: ${shown}`, badgeClass(shown), gateTooltip(k, raw));
    }).join("");
    const hasManualGate = keys.some((k) => displayGateStatus(k, strip[k]) === "MANUAL");
    return `<div class="glass-card">
        <div class="section-head" style="justify-content:space-between;">
          <div><h2>${esc(screen.runId || run.label || "Benchmark Result")}</h2>
          <span class="hint">${esc(hint)}</span></div>
          <div class="run-head-side">
            ${heapRetryNotice(run)}
            <div class="run-head-controls">${runStatusPill(run)}<button class="link-btn" id="jumpToRanking">Jump to ranking</button></div>
          </div>
        </div>
        <div class="results-tabs">${tabs}</div>
        <div class="results-grid">
          <div class="glass-panel results-card">
            <div class="results-label">Results</div>
            <div class="hero-fps">${esc(res["Average FPS"] ?? "-")}</div>
            <div class="hero-caption">Average FPS</div>
            <div class="stat-grid">
              <div class="stat"><div class="k">Min FPS</div><div class="v">${esc(res["Min FPS"] ?? "-")}</div></div>
              <div class="stat"><div class="k">Max FPS</div><div class="v">${esc(res["Max FPS"] ?? "-")}</div></div>
              <div class="stat"><div class="k">1% Low FPS</div><div class="v">${esc(res["1% Low FPS"] ?? "-")}</div></div>
              <div class="stat"><div class="k">0.1% Low FPS</div><div class="v">${esc(res["0.1% Low FPS"] ?? "-")}</div></div>
              <div class="stat"><div class="k">Time (s)</div><div class="v">${esc(res["Time"] ?? "-")}</div></div>
              <div class="stat"><div class="k">Number of Frames</div><div class="v">${esc(res["Number of Frames"] ?? "-")}</div></div>
            </div>
            <div class="sub-heading">Per-Pass Breakdown</div>
            <div class="pass-breakdown">${breakdown}</div>
            <div class="results-label" style="margin-top:16px;">System Specification</div>
            <div class="kv-list">${kvRows(screen.systemSpecification)}</div>
          </div>
          <div class="glass-panel results-card">
            <div class="results-label">Settings &amp; RT Lock</div>
            <div class="kv-list">${kvRows(screen.settings)}</div>
            ${kvSection("Frame Generation", screen.frameGeneration)}
            ${kvSection("Resolution Scaling", screen.resolutionScaling)}
            ${kvSection("Ray Tracing", screen.rayTracing, true)}
          </div>
        </div>
      </div>
      <div class="glass-card integrity-strip">
        <div class="results-label">Integrity Gate Strip</div>
        <div class="badge-row">${stripPills}</div>
        ${hasManualGate ? `<div class="hash-line manual-note" title="${esc(MANUAL_GATE_NOTE)}">${esc(MANUAL_GATE_NOTE)}</div>` : ""}
      </div>`;
  }

  function wireCompare(root) {
    const kit = resultsTab === "freecam" ? "freecam" : "savegame";
    $$("[data-compare-pick]", root).forEach((btn) => {
      btn.onclick = () => {
        const id = btn.dataset.comparePick;
        const picks = comparePicks[kit];
        if (picks.a === id) comparePicks[kit] = { a: picks.b, b: null };
        else if (picks.b === id) picks.b = null;
        else if (!picks.a) picks.a = id;
        else { picks.b = id; resultsMode = "compare"; root.scrollTop = 0; }
        rerenderResults((el) => $$("[data-compare-pick]", el).find((item) => item.dataset.comparePick === id));
      };
    });
    const shown = () => ({ a: $("#compare-a", root)?.value || null, b: $("#compare-b", root)?.value || null });
    $$("[data-compare-side]", root).forEach((select) => {
      select.onchange = () => { comparePicks[kit] = shown(); rerenderResults(`#${select.id}`); };
    });
    const swap = $("#compareSwap", root);
    if (swap) swap.onclick = () => { const { a, b } = shown(); comparePicks[kit] = { a: b, b: a }; rerenderResults("#compareSwap"); };
  }

  function wireResults() {
    const root = $("#viewRoot");
    $$("[role=tab][data-results-tab]", root).forEach((tab, index, tabs) => {
      tab.onclick = () => selectResultsTab(tab.dataset.resultsTab);
      tab.onkeydown = (event) => {
        let next = null;
        if (event.key === "ArrowRight" || event.key === "ArrowDown") next = tabs[(index + 1) % tabs.length];
        else if (event.key === "ArrowLeft" || event.key === "ArrowUp") next = tabs[(index - 1 + tabs.length) % tabs.length];
        else if (event.key === "Home") next = tabs[0];
        else if (event.key === "End") next = tabs[tabs.length - 1];
        if (!next) return;
        event.preventDefault();
        selectResultsTab(next.dataset.resultsTab, true);
      };
    });
    $$("[data-run-toggle]", root).forEach((btn) => {
      btn.onclick = () => toggleRunRow(btn.dataset.runToggle);
    });
    $$("[data-results-mode]", root).forEach((btn) => {
      btn.onclick = () => { resultsMode = btn.dataset.resultsMode; root.scrollTop = 0; rerenderResults(`[data-results-mode="${resultsMode}"]`); };
    });
    $$("[data-track] > summary", root).forEach((summary) => {
      summary.addEventListener("click", () => { const track = summary.parentElement; openTracks.set(track.dataset.track, !track.open); });
    });
    const search = $("#resultsSearch", root);
    if (search) search.oninput = () => {
      resultsFilter.text = search.value;
      const at = search.selectionStart;
      rerenderResults("#resultsSearch");
      $("#resultsSearch")?.setSelectionRange(at, at);
    };
    const consoleFilter = $("#resultsConsole", root);
    if (consoleFilter) consoleFilter.onchange = () => { resultsFilter.console = consoleFilter.value; rerenderResults("#resultsConsole"); };
    const failedFilter = $("#resultsFailed", root);
    if (failedFilter) failedFilter.onchange = () => { resultsFilter.failed = failedFilter.checked; rerenderResults("#resultsFailed"); };
    wireCompare(root);
    $$("[data-result-tab]", root).forEach((btn) => {
      btn.onclick = () => {
        selectedPass = btn.dataset.resultTab;
        rerenderResults((rootEl) => $$("[data-result-tab]", rootEl).find((item) => item.dataset.resultTab === selectedPass));
      };
    });
    const runs = resultRuns();
    $$("[data-run-export]", root).forEach((btn) => {
      btn.onclick = (event) => {
        event.stopPropagation();
        const run = runs.find((item) => item.id === btn.dataset.runExport);
        if (isTauri()) call("export_results_png", run ? run.zip_path : "");
        else call("export_results_png");
      };
    });
    const jump = $("#jumpToRanking");
    if (jump) jump.onclick = () => { resultsMode = "ranking"; root.scrollTop = 0; rerenderResults(); };
    $$("[data-rank-sort]", root).forEach((btn) => {
      btn.onclick = () => {
        const key = btn.dataset.rankSort;
        const dir = rankSort.key !== key ? RANK_COLUMNS[key].first : rankSort.dir === "asc" ? "desc" : "asc";
        rankSort = { key, dir };
        rerenderResults(`[data-rank-sort="${key}"]`);
      };
    });
    $$("tr[data-run-row]", root).forEach((row) => {
      row.onclick = (event) => {
        if (event.target.closest("[data-run-actions]")) return;
        selectRun(row.dataset.runRow);
      };
    });
    $$("[data-run-zip], [data-run-folder]", root).forEach((btn) => {
      btn.onclick = (event) => {
        event.stopPropagation();
        const selectInFolder = btn.dataset.runFolder !== undefined;
        const id = selectInFolder ? btn.dataset.runFolder : btn.dataset.runZip;
        const run = runs.find((item) => item.id === id);
        openResultZip(run ? run.zip_path : "", selectInFolder);
      };
    });
    $$("[data-failed-open]", root).forEach((btn) => {
      btn.onclick = (event) => {
        event.stopPropagation();
        call("open_failed_folder", btn.dataset.failedOpen);
      };
    });
    wireFlightFolders(root);
  }

  // ------------------------------------------------------------------ freecam
  const FREECAM_CONSOLES = [
    { value: "series-s", label: "Series S" },
    { value: "series-x", label: "Series X" },
    { value: "both", label: "Series S, then Series X" },
  ];
  // Peak video memory seen in full flights: about 9 GB with Series S settings, almost 12 GB with Series X.
  const freecamMemory = (consoles) => consoles === "series-s"
    ? "Recommended for Series S: a graphics card with 12 GB of video memory. With 8 GB the game can stutter or crash. Also have 32 GB of RAM and close other programs."
    : "Recommended for Series X: a graphics card with 16 GB of video memory. With 12 GB or less the game can stutter or crash. Also have 32 GB of RAM and close other programs.";
  const FREECAM_REPEATS = [{ value: "1", label: "1" }, { value: "3", label: "3 (shows the spread, warm-up only once)" }, { value: "5", label: "5 (shows the spread, warm-up only once)" }];
  const FREECAM_CAPS = [{ value: "240", label: "240 (default)" }, { value: "60", label: "60" }];

  const fpsText = (value) => (Number.isFinite(value) ? value.toFixed(1) : "-");
  const msText = (value) => (Number.isFinite(value) ? `${value.toFixed(1)} ms` : "-");
  const fpsClass = (fps) => (fps >= 60 ? "good" : fps >= 30 ? "ok" : fps >= 20 ? "low" : "bad");

  function flightDate(value) {
    const date = new Date(value);
    return Number.isNaN(date.getTime()) ? String(value || "") : date.toLocaleString();
  }

  /** The track or route of a flight in words. Rust names it from the SHA-256 of what flew, see `track_group`. */
  const flightTrack = (flight) => flight.track_group?.label || "";

  function flightStatusText(flight) {
    const report = flight.measured || flight.warmup || {};
    return flight.complete ? "COMPLETE" : flight.cancelled ? "CANCELLED" : report.contaminated ? "NOT COMPARABLE" : "INCOMPLETE";
  }

  function flightStatusClass(flight) {
    const report = flight.measured || flight.warmup || {};
    return flight.complete ? "pass" : report.contaminated ? "hold" : "fail";
  }

  function flightStatusPill(flight) {
    const out = outcomeInfo(flight);
    if (out) return pill(out.label, out.cls, out.reason);
    return pill(flightStatusText(flight), flightStatusClass(flight));
  }

  function fpsBar(label, fps, scale, note = "") {
    const known = Number.isFinite(fps);
    const width = known ? Math.max(1, Math.min(100, (fps / scale) * 100)) : 0;
    return `<div class="fps-row" title="${esc(label)}">
      <span class="fps-name">${esc(label)}</span>
      <span class="fps-track"><i class="${known ? fpsClass(fps) : ""}" style="width:${width.toFixed(1)}%"></i></span>
      <span class="fps-value">${known ? `${fpsText(fps)} FPS` : esc(note || "no data")}</span>
    </div>`;
  }

  async function loadFreecam() {
    const bridge = api();
    if (!bridge || typeof bridge.freecam_state !== "function") return;
    try {
      freecam = await bridge.freecam_state();
    } catch (err) {
      freecam = { runner: { ok: false, message: String(err) }, history: [] };
    }
    if (current === "freecam" || current === "results" || current === "benchmarks") renderView();
  }

  /** Points of a flight for how close it stayed to the console, and in the tooltip what was taken off. */
  function fidelityPill(fidelity) {
    if (!Number.isFinite(fidelity?.score)) return "";
    const lines = [...(fidelity.points || []).map((point) => `${point.points} ${point.what}`), ...(fidelity.notChecked || []).map((item) => `Not checked: ${item.what}`)];
    return pill(`Fidelity: ${fidelity.score} of ${fidelity.start}`, fidelity.score < fidelity.start ? "hold" : "pass", lines.join("; ") || "Nothing was taken off.");
  }

  function renderFreecamCompare(history) {
    // The newest full flight of each build, per track or route, console, frame rate cap and kit rules (and VIrage version up to v0.3): only those are comparable.
    const groups = new Map();
    for (const flight of history) {
      const fps = flight.measured?.fps;
      if (!flight.comparable || !Number.isFinite(fps)) continue;
      const { key, title } = flightGroup(flight);
      if (!groups.has(key)) groups.set(key, { title, flights: new Map() });
      const flights = groups.get(key).flights;
      // A flight on a quiet PC goes before a newer one beside a busy program.
      const known = flights.get(flight.slug);
      if (!known || (known.background?.busy && !flight.background?.busy)) flights.set(flight.slug, flight);
    }
    const blocks = [...groups.values()].map(({ title, flights }) => {
      const rows = [...flights.values()].sort((a, b) => b.measured.fps - a.measured.fps);
      const scale = Math.max(60, rows[0].measured.fps);
      return { title, html: rows.map((f) => fpsBar(`${f.build || f.slug}${Number.isFinite(f.fidelity?.score) ? ` (fidelity ${f.fidelity.score})` : ""}${f.background?.busy ? " (PC was busy)" : ""}`, f.measured.fps, scale)).join("") };
    });
    if (!blocks.length) return "";
    const older = blocks.slice(1);
    return `<div class="glass-card"><h2 class="card-title">Fastest builds</h2>
      <p class="card-sub">Newest complete flight of each build, fastest first. A failed check does not leave a build out: it takes fidelity points off. Flights along different tracks or routes are never compared.</p>
      <div class="sub-heading">${esc(blocks[0].title)}</div>${blocks[0].html}
      ${older.length ? `<details class="flight-findings"><summary>Older tracks and settings: ${older.length}</summary>${older.map((block) => `<div class="sub-heading">${esc(block.title)}</div>${block.html}`).join("")}</details>` : ""}</div>`;
  }

  /** What has to be the same before two flights may be compared, as a key and in words. */
  function flightGroup(flight) {
    // The VIrage of Meridian v0.2.0-rc1 had two profiles and wrote down which one flew.
    const early = flight.virage_profile ? `, ${flight.virage_profile} profile of v0.2.0-rc1` : "";
    const flownBy = flight.backend ? flightTrack(flight) : `${flightTrack(flight)}, VIrage ${flight.virage_version || flight.tool?.version || "unknown"}${early}`;
    const title = `${flight.console_label}, cap ${flight.fps_cap}, ${flownBy}, ${flight.rules ? `rules ${flight.rules}` : "rules before 23 Dec 2026"}`;
    // The key of the track is its SHA-256: a name alone never puts two flights together.
    const key = `${flight.track_group.key}, ${title}`;
    return { key, title };
  }

  /** "abismo-key-road" of zone 1 becomes "1. Abismo Key Road", "fast-drive/150kmh-day-night" "6. Fast Drive 150kmh Day Night". */
  function zoneLabel(pass) {
    const name = String(pass.name || "").replace(/[-_/]+/g, " ").trim().replace(/(^| )[a-z]/g, (c) => c.toUpperCase());
    return name ? `${pass.index}. ${name}` : `Zone ${pass.index}`;
  }

  /** How smooth the flight was and what memory it took. Flights of older versions did not record it. */
  function qualityHtml(quality, passes) {
    if (!quality) return "";
    const zone = (index) => zoneLabel(passes.find((pass) => pass.index === index) || { index });
    const gb = (mb) => (Number.isFinite(mb) ? `${(mb / 1024).toFixed(1)} GB` : "-");
    const lines = [["0.1% low", `${oneDecimal(quality.low_01pct_fps)} FPS`], ["P99.9", msText(quality.p999_ms)], ["Time in stutters", `${Number(quality.stutter_pct).toFixed(2)}% (frames that took more than twice as long as those around them)`],
      ["Frames over 50 / 100 / 250 ms", `${quality.over50} / ${quality.over100} / ${quality.over250}`],
      ["Slowest frames", (quality.slowest || []).map((slow) => `${oneDecimal(slow.ms)} ms at ${oneDecimal(slow.second)} s of ${zone(slow.zone)}`).join(", ")],
      ["Most memory", `RAM ${gb(quality.ram_peak_mb)}, video memory ${gb(quality.vram_peak_mb)} of ${gb(quality.vram_total_mb)} (all programs)`],
      ["Frames", quality.engine ? `${quality.engine.shown} shown, ${quality.engine.made} made by the engine` : "The engine's counter was not recorded"]];
    return `<details class="flight-findings"><summary>Smoothness and memory</summary>${lines.map(([key, value]) => `<div class="kv"><span class="k">${esc(key)}</span><span class="v">${esc(value)}</span></div>`).join("")}</details>`;
  }

  function renderFlight(flight) {
    const report = flight.measured || flight.warmup || {};
    const measured = Boolean(flight.measured);
    const passes = Array.isArray(report.passes) ? report.passes : [];
    const scale = Math.max(60, ...passes.map((p) => p.fps).filter(Number.isFinite));
    const statusPill = flightStatusPill(flight);
    const check = flight.check || {};
    const gates = check.gates || {};
    const gatePills = ["G1", "G2", "G3", "G4", "Item5"].filter((k) => gates[k]).map((k) =>
      pill(`${gateId(k)}: ${displayGateStatus(k, gates[k].status)}`, badgeClass(displayGateStatus(k, gates[k].status)), gates[k].detail || "")).join("");
    const parity = check.parity ? pill(`Console settings: ${check.parity.status}`, badgeClass(check.parity.status), check.parity.detail || "") : "";
    const heapMb = flight.nvidia_heap?.active_mb;
    const heap = heapMb ? pill(`Shader heap: ${heapMb} MB`, flight.nvidia_heap.state === "active" ? "pass" : "hold", flight.nvidia_heap.text) : "";
    const beside = flight.background;
    const load = beside ? pill(`Other programs: CPU ${oneDecimal(beside.cpu_avg_pct)}%, GPU ${oneDecimal(beside.gpu_avg_pct)}%`, beside.busy ? "hold" : "pass",
      `Average during the zones. Peaks: CPU ${oneDecimal(beside.cpu_peak_pct)}%, GPU ${oneDecimal(beside.gpu_peak_pct)}%. A zone is marked when they stay at ${beside.limits?.cpu_pct}% or more for ${beside.limits?.seconds} s.`) : "";
    const closest = (Array.isArray(flight.closest_values) ? flight.closest_values : []).map((c) =>
      pill(`Closest available: ${c.key} ${c.used}`, "hold", `The console uses ${c.want}. This build does not offer it, so the flight used the closest value it has.${flight.comparable ? " It costs fidelity points." : " It is not comparable."}`)).join("");
    const fidelity = fidelityPill(flight.fidelity);
    const findings = Array.isArray(check.findings) ? check.findings : [];
    const disturbed = passes.filter((p) => p.disturbances?.length).map((p) => `${zoneLabel(p)}: ${p.disturbances.join(", ")}.`);
    // The Reason box says it already when the outcome has a reason.
    const why = outcomeInfo(flight)?.reason ? "" : flight.crash ? `${flight.crash.title}. ${flight.crash.advice}` : (!flight.complete && !flight.cancelled && (report.reason || flight.note)) || "";
    return `<div class="glass-card flight-card">
      <div class="section-head" style="justify-content:space-between;">
        <div><h2>${esc(flight.build || flight.slug)}</h2>
        <span class="hint">${esc([flight.console_label || flight.console, `cap ${flight.fps_cap}`, flightTrack(flight), flightDate(flight.started_utc)].filter(Boolean).join(", "))}</span></div>
        <div class="run-head-controls">${statusPill}
        ${flight.zip ? `<button class="btn btn-sm" data-flight-zip="${esc(flight.zip)}" title="${esc(`Show in folder: ${cleanPath(flight.zip)}`)}">Show ZIP</button>`
          : `<button class="btn btn-sm" data-flight-pack="${esc(flight.dir)}" title="This flight has no results ZIP yet">Create ZIP</button>`}
        <button class="btn btn-sm" data-flight-dir="${esc(flight.dir)}">Open Folder</button></div>
      </div>
      ${flight.zip ? `<div class="hint flight-zip">Results ZIP: <span class="mono">${esc(cleanPath(flight.zip))}</span></div>` : ""}
      ${why ? `<div class="flight-why">${esc(why)}</div>` : ""}
      ${outcomeReasonHtml(flight)}
      ${measured || !flight.warmup ? "" : `<div class="hint">These numbers are from the warm-up flight. The measured flight did not run.</div>`}
      <div class="flight-body">
        <div class="stat-grid flight-stats">
          <div class="stat"><div class="k">Average FPS</div><div class="v">${fpsText(report.fps)}</div></div>
          <div class="stat"><div class="k">1% Low FPS</div><div class="v">${fpsText(report.low_1pct_fps)}</div></div>
          <div class="stat"><div class="k">P95</div><div class="v">${msText(report.p95_ms)}</div></div>
          <div class="stat"><div class="k">P99</div><div class="v">${msText(report.p99_ms)}</div></div>
        </div>
        <div class="fps-bars">${passes.map((p) => fpsBar(zoneLabel(p), p.fps, scale, p.status)).join("") || `<div class="empty-state">No zone was recorded.</div>`}</div>
      </div>
      ${fidelity || gatePills || parity || closest || heap || load ? `<div class="badge-row">${fidelity}${gatePills}${parity}${closest}${heap}${load}</div>` : ""}
      ${seriesHtml(flight)}
      ${measured ? qualityHtml(flight.quality, passes) : ""}
      ${disturbed.length ? `<details class="flight-findings"><summary>Disturbed zones: ${disturbed.length}</summary>
        ${disturbed.map((line) => `<div class="hint">${esc(line)}</div>`).join("")}</details>` : ""}
      ${findings.length ? `<details class="flight-findings"><summary>Log check: ${findings.length} ${findings.length === 1 ? "note" : "notes"}</summary>
        ${findings.map((f) => `<div class="kv"><span class="k">${esc(f.what)}</span><span class="v">${esc(f.evidence)}</span></div>`).join("")}</details>` : ""}
    </div>`;
  }

  /** True when the flight program has all it needs for a flight. */
  function freecamToolReady() {
    return Boolean(freecam?.runner?.ok && freecam.routes?.length);
  }

  function renderRouteRows() {
    if (!freecam) return `<span></span><div class="hint">Loading...</div>`;
    const routes = freecam.routes || [];
    const route = routes.find((r) => r.file === freecam.route);
    const about = (r) => r.track ? `${r.name} (track, ${r.zones} zones)` : r.name;
    const note = !freecam.runner?.ok ? freecam.runner?.message || "Meridian's own flight program is missing."
      : !route ? "There is no route yet. Record one below."
      : `${Math.round(route.seconds)} s, ${route.track ? "starts at " : ""}${route.time_of_day || "-"}, weather ${route.weather || "-"}. ${route.bundled ? "Comes with Meridian." : "Recorded on this PC."} The queue flies it too.`;
    return `<label class="field-label" for="freecamRoute">Track or route</label>
          <div class="freecam-tool">
            ${routes.length ? selectHtml("freecamRoute", routes.map((r) => ({ value: r.file, label: about(r), title: cleanPath(r.file) })), freecam.route) : `<div class="hint">None</div>`}
            ${route && !route.bundled ? `<button class="btn btn-sm btn-danger" id="freecamRouteDelete">Delete</button>` : ""}
          </div>
          <span></span><div class="hint ${freecam.runner?.ok && route ? "" : "freecam-warn"}">${esc(note)}</div>`;
  }

  /** The state of the recorder in words, and which of its buttons work now. */
  function recorderView() {
    const { phase, error, text, seconds } = recorder;
    const flyable = ["ready", "saved"].includes(phase);
    const words = {
      "": text || "Closed.", starting: "The game starts. Leave the keyboard alone until it says Ready.", loading: "The game world loads.",
      ready: "Ready. Click the Route recorder window and fly to the start of your scene.", recording: `Recording, ${Math.floor(seconds)} s.`,
      recorded: `Recorded ${Number(seconds).toFixed(1)} s. Not saved yet.`, saved: "Saved and chosen as the route. You can record another one.",
      closing: "The game closes.", done: "The game closes.",
    };
    return {
      words: words[phase] ?? text, error,
      enabled: {
        recorderOpen: !phase && !state.live?.running && Boolean(freecam?.runner?.ok && freecamForm.slug),
        recorderRecord: flyable, recorderEnd: phase === "recording", recorderSave: phase === "recorded",
        recorderDiscard: phase === "recorded", recorderClose: flyable || phase === "recorded",
      },
    };
  }

  function renderRecorder() {
    const view = recorderView();
    const button = (id, label, cls = "") => `<button class="btn ${cls}" id="${id}" ${view.enabled[id] ? "" : "disabled"}>${label}</button>`;
    return `<div class="glass-card">
        <h2 class="card-title">Record a Route</h2>
        <p class="card-sub">Starts the build chosen above and lets you fly the camera by hand. W A S D move, E and Q go up and down, the arrow keys turn, Shift is faster, Ctrl is slower. R starts and stops a recording without leaving the game. A route takes 5 s to 10 min.</p>
        <div class="freecam-form">
          <label class="field-label" for="routeName">Route name</label>
          <div class="freecam-tool"><input type="text" id="routeName" maxlength="80" value="${esc(routeName)}" placeholder="Date and time, if left empty" spellcheck="false" /></div>
        </div>
        <div class="freecam-actions">
          ${button("recorderOpen", "Open Recorder", "btn-primary")}${button("recorderRecord", "Record")}${button("recorderEnd", "Stop")}${button("recorderSave", "Save")}${button("recorderDiscard", "Discard")}${button("recorderClose", "Close Recorder")}
        </div>
        <div class="hint" id="recorderWords" role="status">${esc(view.words)}</div>
        <div class="flight-why ${view.error ? "" : "hidden"}" id="recorderError" role="alert">${esc(view.error)}</div>
      </div>`;
  }

  /** Shows what the recorder said without drawing the page again, so a half-typed name stays. */
  function updateRecorder() {
    const words = $("#recorderWords");
    if (!words) return;
    const view = recorderView();
    words.textContent = view.words;
    const error = $("#recorderError");
    error.textContent = view.error;
    error.classList.toggle("hidden", !view.error);
    Object.entries(view.enabled).forEach(([id, on]) => { $(`#${id}`).disabled = !on; });
  }

  function renderFreecam() {
    const history = Array.isArray(freecam?.history) ? freecam.history : [];
    const builds = (state.builds || []).filter((card) => card && !card.blocked && buildHasExe(card));
    if (!builds.some((card) => card.slug === freecamForm.slug)) {
      freecamForm.slug = (builds.find((card) => card.slug === selectedBuildSlug) || builds[0] || {}).slug || "";
    }
    const running = Boolean(state.live?.running);
    const ready = freecamToolReady() && freecamForm.slug && !running;
    return `<div class="view">
      <div class="glass-card">
        <h2 class="card-title">Freecam Flight</h2>
        <p class="card-sub">Flies the camera along the same track or route for every build. The first flight compiles the shaders, the second one is measured. Results stay on this PC.</p>
        <div class="freecam-form">
          ${renderRouteRows()}
          <label class="field-label" for="freecamBuild">Build</label>
          ${builds.length ? selectHtml("freecamBuild", builds.map((card) => ({ value: card.slug, label: card.name || card.slug })), freecamForm.slug)
            : `<div class="hint">No build has an exe yet. Build one on the Benchmarks page first.</div>`}
          <label class="field-label" for="freecamConsole">Console settings</label>
          ${selectHtml("freecamConsole", FREECAM_CONSOLES, freecamForm.consoles)}
          <span></span><div class="hint" id="freecamMemory">${esc(freecamMemory(freecamForm.consoles))}</div>
          <label class="field-label" for="freecamCap">Frame rate cap</label>
          ${selectHtml("freecamCap", FREECAM_CAPS, freecamForm.cap)}
          <span></span><label class="freecam-check"><input type="checkbox" id="freecamSkip" ${freecamForm.skipWarmup ? "checked" : ""} /> Skip the warm-up flight (only if this build already flew: shader stutter lowers the result)</label>
          <label class="field-label" for="freecamRepeats">Flights in a row</label>
          ${selectHtml("freecamRepeats", FREECAM_REPEATS, freecamForm.repeats)}
          <span></span><label class="freecam-check"><input type="checkbox" id="freecamIdle" ${freecamForm.waitIdle ? "checked" : ""} /> Wait until other programs are quiet before each flight (10 minutes at most)</label>
        </div>
        <div class="freecam-actions">
          <button class="btn btn-primary" id="freecamStart" ${ready ? "" : "disabled"}>Start Flight</button>
          <button class="btn" id="freecamAbort" ${running ? "" : "disabled"}>Abort</button>
          <button class="link-btn" id="freecamConsoleLink">Live Console</button>
        </div>
        <div class="flight-why ${freecamNotice ? "" : "hidden"}" id="freecamNotice" role="status">${noticeHtml(freecamNotice)}</div>
      </div>
      ${renderRecorder()}
      <div class="glass-card status-strip" id="statusStrip">
        <div class="strip-title">LIVE RUN STATUS</div>
        <span class="state" id="liveState">IDLE</span>
        <span class="pass" id="livePass">Scene: -</span>
        <span class="metric" id="liveElapsed">Elapsed: 0.0s</span>
        <span class="metric" id="liveFps">Live FPS: -</span>
      </div>
      ${renderFreecamCompare(history)}
      ${history.length ? history.slice(0, 30).map(renderFlight).join("") : `<div class="glass-card empty-state">No flights yet.</div>`}
      ${history.length > 30 ? `<div class="hint">Showing the newest 30 of ${history.length} flights. Older ones are in ${esc(freecam.root)}.</div>` : ""}
    </div>`;
  }

  function showFreecamNotice(message) {
    freecamNotice = message || "";
    const el = $("#freecamNotice");
    if (el) { el.innerHTML = noticeHtml(freecamNotice); el.classList.toggle("hidden", !freecamNotice); }
  }

  function setFreecamRunning(running) {
    const start = $("#freecamStart");
    if (start) start.disabled = running || !freecamToolReady() || !freecamForm.slug;
    const abort = $("#freecamAbort");
    if (abort) abort.disabled = !running;
    updateRecorder();
  }

  function wireFreecam() {
    const on = (sel, event, fn) => { const el = $(sel); if (el) el[event] = () => fn(el); };
    on("#freecamRoute", "onchange", async (el) => { await call("set_freecam_route", el.value); await loadFreecam(); });
    on("#freecamRouteDelete", "onclick", async () => {
      const route = freecam.routes.find((r) => r.file === freecam.route);
      if (!route || !window.confirm(`Delete the route "${route.name}"? This cannot be undone. Results of earlier flights stay.`)) return;
      await call("delete_route", route.file);
      await loadFreecam();
    });
    on("#routeName", "oninput", (el) => { routeName = el.value; });
    on("#recorderOpen", "onclick", async () => {
      recorder = { phase: "starting", text: "", error: "", seconds: 0 };
      updateRecorder();
      const result = await call("start_recorder", freecamForm);
      if (!result?.ok) { recorder = { phase: "", text: "", error: result?.message || "The recorder did not start.", seconds: 0 }; updateRecorder(); }
    });
    on("#recorderRecord", "onclick", () => call("tell_recorder", "record"));
    on("#recorderEnd", "onclick", () => call("tell_recorder", "end"));
    on("#recorderSave", "onclick", () => call("tell_recorder", "save", routeName));
    on("#recorderDiscard", "onclick", () => { if (window.confirm("Discard this recording?")) call("tell_recorder", "discard"); });
    on("#recorderClose", "onclick", () => {
      if (recorder.phase === "recorded" && !window.confirm("The recording is not saved. Close the recorder and lose it?")) return;
      call("tell_recorder", "stop");
    });
    on("#freecamBuild", "onchange", (el) => { freecamForm.slug = el.value; });
    on("#freecamConsole", "onchange", (el) => { freecamForm.consoles = el.value; $("#freecamMemory").textContent = freecamMemory(el.value); });
    on("#freecamCap", "onchange", (el) => { freecamForm.cap = el.value; });
    on("#freecamSkip", "onchange", (el) => { freecamForm.skipWarmup = el.checked; });
    on("#freecamRepeats", "onchange", (el) => { freecamForm.repeats = el.value; });
    on("#freecamIdle", "onchange", (el) => { freecamForm.waitIdle = el.checked; });
    on("#freecamStart", "onclick", async () => {
      setFreecamRunning(true);
      showFreecamNotice("");
      const result = await call("start_freecam", freecamForm);
      showFreecamNotice(result?.ok ? "" : result?.message);
      if (!result?.ok) setFreecamRunning(false);
    });
    on("#freecamAbort", "onclick", () => { pushLiveLog("Abort requested"); call("abort_run"); });
    on("#freecamConsoleLink", "onclick", () => { current = "benchmarks"; updateNav(); updateTopbar(); renderView(); });
    wireFlightFolders($("#viewRoot"));
  }

  function wireFlightFolders(root) {
    $$("[data-flight-dir]", root).forEach((btn) => {
      btn.onclick = (event) => {
        event.stopPropagation();
        call("open_folder", btn.dataset.flightDir);
      };
    });
    $$("[data-flight-zip]", root).forEach((btn) => {
      btn.onclick = (event) => {
        event.stopPropagation();
        call("open_result_zip_folder", btn.dataset.flightZip);
      };
    });
    $$("[data-flight-pack]", root).forEach((btn) => {
      btn.onclick = async (event) => {
        event.stopPropagation();
        btn.disabled = true;
        const result = await call("zip_flight", btn.dataset.flightPack);
        toast(result?.ok ? `Results ZIP: ${result.zip}` : result?.message || "Could not create the results ZIP");
        await loadFreecam();
      };
    });
  }

  function renderGates() {
    const data = state.results || {};
    const liveGate = state.latestGateReceipt || null;
    const liveGates = liveGate && liveGate.gates ? liveGate.gates : null;
    const usingLive = Boolean(liveGates && Object.keys(liveGates).length);
    const receipt = usingLive ? { gates: liveGates } : (data.gateReceipt || {});
    const gates = receipt.gates || {};
    const held = usingLive ? liveGate.consoleValuesHeld : data.consoleValuesHeld;
    const verdict = usingLive ? (liveGate.overall || "") : (data.gateOverall || "");
    // The backend settles this already. A PASS never stands next to console values that did not hold.
    const overall = held === false && badgeClass(verdict) === "pass" ? "HOLD" : verdict;
    const runStatus = usingLive ? (liveGate.runStatus || "") : "";
    const gateLabel = usingLive ? (liveGate.label || "No benchmark results yet") : (data.latestLabel || "No benchmark results yet");
    const hasReceipt = Object.keys(gates).length > 0;
    const anyManualGate = GATES.some(([, key]) => gateIsManual(key, (gates[key] || {}).status || "-"));
    const gateCards = GATES.map(([id, key, caption]) => {
      const gate = gates[key] || {};
      const rawStatus = gate.status || "-";
      const unchecked = rawStatus === "-";
      const status = unchecked && hasReceipt ? "NOT CHECKED" : displayGateStatus(key, rawStatus);
      const tip = gateTooltip(key, rawStatus);
      return `<div class="gate-card ${badgeClass(status)}"${tip ? ` title="${esc(tip)}"` : ""}>
        <div class="gate-status"${tip ? ` title="${esc(tip)}"` : ""}>${esc(status)}</div>
        <div class="gate-caption">${esc(`${id} ${caption}`)}</div>
        <div class="gate-detail">${esc(gate.detail || (unchecked ? (hasReceipt ? "This run's receipt has no check for it." : "No receipt") : ""))}</div>
      </div>`;
    }).join("");
    const failed = state.failedRuns || [];
    const failedRows = failed.length ? failed.map((row) => `
      <tr>
        <td class="mono">${esc(row.name)}</td>
        <td>${pill(row.status)}</td>
        <td>${pill(row.failureKind)}</td>
        <td class="mono">${esc(row.codes)}</td>
        <td class="reason-cell" title="${esc(row.reason)}">${esc(row.reason || "-")}</td>
        <td><button class="btn btn-sm" data-failed-open="${esc(row.name)}">Open Log Folder</button></td>
      </tr>`).join("") : `<tr><td colspan="6" class="empty-state">No quarantined failed runs found.</td></tr>`;
    return `<div class="view">
      <div class="glass-card">
        <div class="section-head" style="justify-content:space-between;">
          <div><h2 class="card-title">Gates G0 to G6</h2>
          <div class="card-sub">${esc(gateLabel)}</div></div>
          <div class="gates-head-side">
            <div class="badge-row">
              ${pill(`Overall: ${overall || "-"}`, badgeClass(overall))}
              ${runStatus && runStatus !== "COMPLETED" ? pill(runStatus, badgeClass(runStatus)) : ""}
              ${pill(`consoleValuesHeld: ${held === true ? "true" : held === false ? "false" : "-"}`, held === true ? "pass" : held === false ? "fail" : "")}
            </div>
            <div class="toolbar-group">
              <button class="btn btn-sm" id="openElevatedLogs" title="Open the folder with the logs">Open Elevated Logs</button>
              <button class="btn btn-sm" id="openZipsFolder">Open Zips Folder</button>
            </div>
          </div>
        </div>
        <div class="gates-grid">${gateCards}</div>
        ${anyManualGate ? `<div class="gate-note" title="${esc(MANUAL_GATE_NOTE)}">${esc(MANUAL_GATE_NOTE)}</div>` : ""}
      </div>
      <div class="glass-card">
        <h2 class="card-title">Failed Runs Quarantine</h2>
        <p class="card-sub">Quarantined failed runs with crash details.</p>
        <div class="table-wrap"><table>
          <thead><tr><th>Run ID</th><th>Status</th><th>Failure</th><th>TDR / Crash Codes</th><th>Reason</th><th></th></tr></thead>
          <tbody>${failedRows}</tbody>
        </table></div>
      </div>
    </div>`;
  }

  function wireGates() {
    $$("[data-failed-open]", $("#viewRoot")).forEach((btn) => {
      btn.onclick = () => call("open_failed_folder", btn.dataset.failedOpen);
    });
    const elevLogs = $("#openElevatedLogs");
    if (elevLogs) elevLogs.onclick = () => call("open_elevated_logs_folder");
    const zips = $("#openZipsFolder");
    if (zips) zips.onclick = () => call("open_kit_zips_folder");
  }

  function updateCardHtml() {
    const noticeClass = updateState.error ? "" : "hidden";
    const betaEnabled = Boolean(state && state.beta_updates);
    const channelLabel = betaEnabled ? "beta" : (state && state.update_channel) || "stable";
    return `<div class="glass-card" style="grid-column:1/-1;">
      <h2 class="card-title">App Updates</h2>
      <p class="card-sub">Meridian was called Dora Bench until v0.2.0-rc3a. Settings, builds and results are the same.</p>
      <p class="card-sub">Meridian checks GitHub only when you click Check for updates. No background update request is made. The download is verified before it is installed.</p>
      <div class="kv-list">
        <div class="kv"><span class="k">Installed version</span><span class="v">v${esc(state.version || "-")}</span></div>
        <div class="kv"><span class="k">Channel</span><span class="v" id="updateChannel">${esc(channelLabel)}</span></div>
        <div class="kv"><span class="k">Status</span><span class="v" id="updateStatus">${esc(updateState.status || "Not checked yet.")}</span></div>
      </div>
      <div class="setting-row" style="margin-top:10px;">
        <div class="label-col">
          <div class="label">Receive beta updates</div>
          <div class="desc">Check the opt-in beta channel (meridian-beta.json) for pre-release builds when you click Check for updates.</div>
        </div>
        <label style="display:flex;align-items:center;gap:8px;font-size:12px;color:var(--text);">
          <input type="checkbox" id="settingsBetaUpdates" ${betaEnabled ? "checked" : ""} />
          Beta channel
        </label>
      </div>
      <div class="card-sub ${updateState.notes ? "" : "hidden"}" id="updateNotes" style="white-space:pre-wrap;margin-top:8px;">${esc(updateState.notes || "")}</div>
      <div class="inline-notice ${noticeClass}" id="updateNotice" role="alert">${esc(updateState.error || "")}</div>
      <div class="toolbar-group" style="margin-top:10px;">
        <button class="btn btn-sm" id="checkUpdates" ${updateState.busy ? "disabled" : ""}>Check for updates</button>
        <button class="btn btn-sm btn-primary ${updateState.available ? "" : "hidden"}" id="installUpdate" ${updateState.busy || (state.live && state.live.running) ? "disabled" : ""}>Install update and restart</button>
      </div>
    </div>`;
  }

  function syncUpdateCard() {
    const status = $("#updateStatus");
    if (!status) return;
    status.textContent = updateState.status || "Not checked yet.";
    const notes = $("#updateNotes");
    if (notes) {
      notes.textContent = updateState.notes || "";
      notes.classList.toggle("hidden", !updateState.notes);
    }
    const notice = $("#updateNotice");
    if (notice) {
      notice.textContent = updateState.error || "";
      notice.classList.toggle("hidden", !updateState.error);
    }
    const check = $("#checkUpdates");
    if (check) check.disabled = updateState.busy;
    const install = $("#installUpdate");
    if (install) {
      install.classList.toggle("hidden", !updateState.available);
      install.disabled = updateState.busy || Boolean(state.live && state.live.running);
    }
  }

  function renderSettings() {
    const s = state.settings || {};
    const fields = s.fields || [];
    if (!Object.keys(settingsDraft).length) {
      fields.forEach((f) => { settingsDraft[f.key] = f.value; });
    }
    const fieldRows = fields.map((f) => `
      <div class="setting-row">
        <div class="label-col"><div class="label">${esc(f.label)}</div><div class="desc">${esc(f.desc)}</div></div>
        <input class="setting-input" data-setting-key="${esc(f.key)}" value="${esc(settingsDraft[f.key] ?? "")}"
               style="width:46%;min-width:180px;background:var(--field,rgba(9,13,22,.62));border:1px solid var(--border);border-radius:var(--radius-ctrl);padding:8px 10px;font-family:var(--mono);font-size:11px;outline:none;" />
      </div>`).join("");
    return `<div class="view">
      <div class="settings-grid">
        <div class="glass-card">
          <h2 class="card-title">Paths &amp; Defaults</h2>
          <p class="card-sub">Project paths and defaults.</p>
          ${fieldRows}
          <div class="toolbar-group" style="margin-top:12px;">
            <button class="btn btn-primary btn-sm" id="saveSettings">Save project</button>
            <button class="btn btn-sm" id="reuseSavedPaths">Reuse saved paths</button>
            <button class="btn btn-sm" id="settingsOpenKit">Open Kit Folder</button>
          </div>
        </div>
        <div class="glass-card">
          <h2 class="card-title">Appearance</h2>
          <div class="setting-row">
            <div class="label-col"><div class="label">Theme</div></div>
            ${selectHtml("settingsTheme",
              (state.themes && state.themes.length
                ? state.themes
                : (s.themeOptions || ["Dora", "Luna", "Orchid", "Seafoam"]).map((name) => ({ id: name, name }))
              ).map((t) => ({ value: t.id, label: t.name })),
              s.theme || "Dora")}
          </div>
          <div class="setting-row">
            <div class="label-col"><div class="label">Background Image</div></div>
            <div class="toolbar-group">
              <button class="btn btn-sm" id="settingsSetBackground">Background Image</button>
              <button class="btn btn-sm btn-ghost" id="settingsClearBackground">Clear</button>
            </div>
          </div>
          <div class="setting-row">
            <div class="label-col"><div class="label">Dim</div></div>
            <div style="display:flex;align-items:center;gap:8px;">
              <input type="range" id="bgDimSlider" min="0.15" max="0.90" step="0.01" value="${Number.isFinite(Number(s.background_dim)) ? Number(s.background_dim) : 0.90}" />
              <span class="value" id="bgDimValue" style="min-width:38px;text-align:right;">${(Number.isFinite(Number(s.background_dim)) ? Number(s.background_dim) : 0.90).toFixed(2)}</span>
            </div>
          </div>
          <div class="setting-row">
            <div class="label-col"><div class="label">Backdrop Blur</div></div>
            <div style="display:flex;align-items:center;gap:8px;">
              <input type="range" id="bgBlurSlider" min="0" max="24" step="1" value="${Number.isFinite(Number(s.background_blur)) ? Number(s.background_blur) : 0}" />
              <span class="value" id="bgBlurValue" style="min-width:38px;text-align:right;">${Number.isFinite(Number(s.background_blur)) ? Number(s.background_blur) : 0}px</span>
            </div>
          </div>
          <div class="setting-row">
            <div class="label-col"><div class="label">Themes</div></div>
            <button class="btn btn-sm" id="settingsOpenThemes">Open Themes Folder</button>
          </div>
          <div class="setting-row">
            <div class="label-col">
              <div class="label"><label for="settingsTelemetryEnabled">Allow telemetry</label></div>
              <div class="desc">Off by default. Nothing is sent unless you turn this on. Benchmark results stay on this PC.</div>
            </div>
            <input type="checkbox" id="settingsTelemetryEnabled" aria-label="Allow telemetry" ${s.telemetry_enabled === true ? "checked" : ""}
                   style="width:18px;height:18px;accent-color:var(--accent);cursor:pointer;flex-shrink:0;" />
          </div>
          <div class="setting-row">
            <div class="label-col">
              <div class="label"><label for="settingsMcpFlights">Let AI assistants start runs</label></div>
              <div class="desc">Off by default. For the separate program meridian-mcp. It can start Freecam flights and Activity Kit runs, which start the game on this PC. Reading states and results works without this.</div>
            </div>
            <input type="checkbox" id="settingsMcpFlights" ${s.mcp_flights === true ? "checked" : ""}
                   style="width:18px;height:18px;accent-color:var(--accent);cursor:pointer;flex-shrink:0;" />
          </div>
          <div class="setting-row">
            <div class="label-col"><div class="label">Active Kit</div></div>
            <div class="value">${esc(s.testKit || "-")}</div>
          </div>
        </div>
        ${updateCardHtml()}
        <div class="glass-card" style="grid-column:1/-1;">
          <h2 class="card-title">Kit &amp; Workspace</h2>
          <div class="kv-list">
            <div class="kv"><span class="k">Project kit</span><span class="v">${esc(s.projectRoot || "-")}</span></div>
            <div class="kv"><span class="k">Kit root</span><span class="v">${esc(s.kitRoot || "-")}</span></div>
            <div class="kv"><span class="k">State file</span><span class="v">${esc(s.statePath || "-")}</span></div>
          </div>
          <div class="setting-row">
            <div class="label-col">
              <div class="label">Benchmarks without administrator rights</div>
              <div class="desc" id="allowNote">${esc(state.runsWithoutAdmin ? "Your Windows account may record frame times. Only a new NVIDIA heap size still needs administrator rights."
                : allowNotice || "The Activity Kit needs administrator rights to record frame times. Allow it once for your Windows account, and you can start Meridian normally. Freecam does not need this.")}</div>
            </div>
            ${state.runsWithoutAdmin ? pill("Allowed", "pass") : ALLOW_BUTTON}
          </div>
          <div class="setting-row">
            <div class="label-col">
              <div class="label">Shader caches</div>
              <div class="desc">Free disk space. Old builds are those that are no longer in Meridian or cannot run, and those whose cache did not change for 30 days. You see the size first. Games, saves, builds and results stay.</div>
            </div>
            <div class="toolbar-group">
              <button class="btn btn-sm" data-clean-caches="old" ${state.live && state.live.running ? "disabled" : ""}>Clean old builds</button>
              <button class="btn btn-sm btn-ghost" data-clean-caches="all" ${state.live && state.live.running ? "disabled" : ""}>Clean all</button>
            </div>
          </div>
          <div class="toolbar-group" style="margin-top:12px;">
            <button class="btn btn-sm" id="settingsRefresh">Refresh</button>
            <button class="btn btn-sm" id="settingsOpenKitFolder">Open Kit Folder</button>
          </div>
        </div>
      </div>
    </div>`;
  }

  function wireSettings() {
    $$("[data-setting-key]", $("#viewRoot")).forEach((input) => {
      input.oninput = () => { settingsDraft[input.dataset.settingKey] = input.value; };
    });
    const save = $("#saveSettings");
    if (save) save.onclick = async () => {
      const payload = Object.assign({}, settingsDraft);
      const theme = $("#settingsTheme");
      if (theme) payload.theme = theme.value;
      const result = await call("save_settings", payload);
      if (result && result.ok) settingsDraft = {};
    };
    const reuseSaved = $("#reuseSavedPaths");
    if (reuseSaved) reuseSaved.onclick = async () => {
      const payload = Object.assign({}, settingsDraft);
      const theme = $("#settingsTheme");
      if (theme) payload.theme = theme.value;
      const saved = await call("save_settings", payload);
      if (!(saved && saved.ok)) return;
      const result = await call("reuse_saved_paths");
      if (result && result.ok) {
        settingsDraft = {};
        renderAll();
      }
    };
    $$("#settingsOpenKit, #settingsOpenKitFolder").forEach((btn) => {
      btn.onclick = () => call("open_kit_folder");
    });
    const theme = $("#settingsTheme");
    if (theme) theme.onchange = async () => {
      applyTheme(theme.value);
      await call("save_settings", { theme: theme.value });
    };
    const setBg = $("#settingsSetBackground");
    if (setBg) setBg.onclick = () => {
      const path = window.prompt("Background image path (.png, .jpg, .jpeg, .webp)", "");
      if (!path || !path.trim()) return;
      call("set_background_image", path.trim());
    };
    const clearBg = $("#settingsClearBackground");
    if (clearBg) clearBg.onclick = () => call("clear_background_image");
    const dimSlider = $("#bgDimSlider");
    if (dimSlider) {
      dimSlider.oninput = () => {
        const value = Number(dimSlider.value);
        document.documentElement.style.setProperty("--bg-dim", String(value));
        const label = $("#bgDimValue");
        if (label) label.textContent = value.toFixed(2);
      };
      dimSlider.onchange = () => call("save_settings", { background_dim: Number(dimSlider.value) });
    }
    const blurSlider = $("#bgBlurSlider");
    if (blurSlider) {
      blurSlider.oninput = () => {
        const value = Number(blurSlider.value);
        document.documentElement.style.setProperty("--bg-blur", `${value}px`);
        const label = $("#bgBlurValue");
        if (label) label.textContent = `${value}px`;
      };
      blurSlider.onchange = () => call("save_settings", { background_blur: Number(blurSlider.value) });
    }
    const themesBtn = $("#settingsOpenThemes");
    if (themesBtn) themesBtn.onclick = () => call("open_themes_folder");
    const telemetry = $("#settingsTelemetryEnabled");
    if (telemetry) telemetry.onchange = async () => {
      const result = await call("set_telemetry_enabled", telemetry.checked);
      if (!(result && result.ok)) telemetry.checked = !telemetry.checked;
    };
    const mcpFlights = $("#settingsMcpFlights");
    if (mcpFlights) mcpFlights.onchange = async () => {
      const result = await call("set_mcp_flights", mcpFlights.checked);
      if (!(result && result.ok)) mcpFlights.checked = !mcpFlights.checked;
    };
    const betaUpdates = $("#settingsBetaUpdates");
    if (betaUpdates) betaUpdates.onchange = async () => {
      const result = await call("set_beta_updates", betaUpdates.checked);
      if (!(result && result.ok)) {
        betaUpdates.checked = !betaUpdates.checked;
      } else {
        updateState = { busy: false, available: false, status: "Not checked yet.", notes: "", error: "" };
        syncUpdateCard();
      }
    };
    const cleanButtons = $$("[data-clean-caches]", $("#viewRoot"));
    cleanButtons.forEach((btn) => { btn.onclick = async () => {
      const oldOnly = btn.dataset.cleanCaches === "old";
      cleanButtons.forEach((other) => { other.disabled = true; });
      try {
        const preview = await call("clean_shader_caches", oldOnly, true);
        if (!preview || !preview.ok) return;
        const { caches, skipped, files } = preview.report;
        const line = (c) => `${c.build} (${c.kind === "freecam" ? `Freecam, ${c.console === "series-x" ? "Series X" : "Series S"}` : "Activity Kit"}): ${c.gb.toFixed(2)} GB`;
        const list = (rows) => rows.slice(0, 12).map(line).concat(rows.length > 12 ? [`and ${rows.length - 12} more`] : []);
        const left = skipped.length ? ["", "These stay, because other files are in them or they cannot be checked:", ...list(skipped)] : [];
        if (!files) {
          if (left.length) window.alert(["There is no shader cache to delete.", ...left].join("\n"));
          else toast(oldOnly ? "Old builds have no shader caches." : "There are no shader caches.");
          return;
        }
        const question = [
          `Delete ${preview.report.gb.toFixed(2)} GB of shader caches (${files.toLocaleString("en-US")} files)?`, "", ...list(caches), ...left, "",
          "Games, saves, builds and results stay. The next run of these builds makes their shaders again, so it takes longer to start.",
        ];
        if (window.confirm(question.join("\n"))) await call("clean_shader_caches", oldOnly, false);
      } finally {
        cleanButtons.forEach((other) => { other.disabled = Boolean(state.live && state.live.running); });
      }
    }; });
    const refresh = $("#settingsRefresh");
    if (refresh) refresh.onclick = () => refreshState();
    const checkUpdates = $("#checkUpdates");
    if (checkUpdates) checkUpdates.onclick = async () => {
      if (updateState.busy) return;
      const bridge = api();
      if (!bridge || typeof bridge.check_for_app_update !== "function") {
        toast("App updates are available in the desktop app.");
        return;
      }
      updateState = { ...updateState, busy: true, status: "Checking for updates...", error: "" };
      syncUpdateCard();
      try {
        const result = await bridge.check_for_app_update();
        if (result && result.ok) {
          if (result.available) {
            updateState = {
              checked: true, available: true, version: result.version || "",
              notes: result.notes || "", status: `Version ${result.version} is available.`,
              busy: false, error: "",
            };
            toast(`Meridian ${result.version} is available.`);
          } else {
            updateState = {
              checked: true, available: false, version: "", notes: "",
              status: "Meridian is up to date.", busy: false, error: "",
            };
            toast("Meridian is up to date.");
          }
        } else {
          const message = (result && result.message) || "Update check returned no answer.";
          updateState = { ...updateState, checked: true, available: false, status: "Could not check for updates.", busy: false, error: message };
          toast(message);
        }
      } catch (err) {
        const message = String(err && err.message ? err.message : err);
        updateState = { ...updateState, checked: true, available: false, status: "Could not check for updates.", busy: false, error: message };
        toast(message);
      }
      syncUpdateCard();
    };
    const installUpdate = $("#installUpdate");
    if (installUpdate) installUpdate.onclick = async () => {
      if (updateState.busy || !updateState.available) return;
      const bridge = api();
      if (!bridge || typeof bridge.install_app_update !== "function") return;
      if (!window.confirm(`Install Meridian ${updateState.version}? Meridian will close and restart.`)) return;
      updateState = { ...updateState, busy: true, status: `Downloading Meridian ${updateState.version}...`, error: "" };
      syncUpdateCard();
      try {
        const result = await bridge.install_app_update();
        if (result && result.ok) {
          updateState = { ...updateState, busy: false, status: result.message || "Installing update. Meridian will restart." };
          toast(updateState.status);
        } else {
          const message = (result && result.message) || "Could not install the update.";
          updateState = { ...updateState, busy: false, status: "Update failed.", error: message };
          toast(message);
        }
      } catch (err) {
        const message = String(err && err.message ? err.message : err);
        updateState = { ...updateState, busy: false, status: "Update failed.", error: message };
        toast(message);
      }
      syncUpdateCard();
    };
  }

  function renderView() {
    const root = $("#viewRoot");
    if (!root || !state) return;
    // Results re-renders on every selection, sort and refresh: keep the scroll position there.
    const keepScroll = ["results", "freecam"].includes(current) && renderedView === current;
    const scrollTop = keepScroll ? root.scrollTop : 0;
    const rankLeft = keepScroll ? ($(".rank-wrap", root)?.scrollLeft || 0) : 0;
    let html = "";
    if (current === "benchmarks") {
      html = renderBenchmarks(); root.innerHTML = html; wireBenchmarks();
      if (renderedView !== "benchmarks") { renderedView = "benchmarks"; loadFreecam(); }
    }
    else if (current === "builds") { html = renderBuilds(); root.innerHTML = html; wireBuilds(); }
    else if (current === "freecam") {
      root.innerHTML = renderFreecam();
      wireFreecam();
      if (renderedView !== "freecam") { renderedView = "freecam"; loadFreecam(); }
    }
    else if (current === "results") {
      html = renderResults(); root.innerHTML = html; wireResults();
      if (renderedView !== "results") { renderedView = "results"; loadFreecam(); }
    }
    else if (current === "gates") { html = renderGates(); root.innerHTML = html; wireGates(); }
    else { html = renderSettings(); root.innerHTML = html; wireSettings(); }
    root.scrollTop = scrollTop;
    const rankWrap = rankLeft ? $(".rank-wrap", root) : null;
    if (rankWrap) rankWrap.scrollLeft = rankLeft;
    renderedView = current;
    updateLiveStrip(state.live || {});
  }

  function updateLiveStrip(live) {
    if (!live) return;
    const stateEl = $("#liveState");
    if (!stateEl) return;
    stateEl.textContent = live.state || "IDLE";
    stateEl.classList.toggle("running", Boolean(live.running));
    const p = $("#livePass");
    if (p) p.textContent = live.scene ? `Scene: ${live.scene}${live.retry ? ` (${live.retry})` : ""}` : (live.pass || "Scene: -");
    const e = $("#liveElapsed"); if (e) e.textContent = `Elapsed: ${Number(live.elapsed || 0).toFixed(1)}s`;
    const f = $("#liveFps"); if (f) f.textContent = `Live FPS: ${live.fps || "-"}`;
    const v = $("#liveVram"); if (v) v.textContent = `VRAM: ${live.vram || "-"}`;
    const ft = $("#liveFrametime"); if (ft) ft.textContent = `Frame: ${live.frametime || "-"}`;
    const dr = $("#liveDraws"); if (dr) dr.textContent = `Draws: ${live.draws || "-"}`;
  }

  async function refreshState() {
    const bridge = api();
    if (!bridge) return;
    try {
      state = await bridge.get_state();
      renderAll();
    } catch (err) {
      setStatus("Bridge error: " + String(err));
    }
  }

  async function pollLive() {
    const bridge = api();
    if (bridge && typeof bridge.live_status === "function") {
      try {
        const live = await bridge.live_status();
        // A run of another window or of the command line sends no event here when it ends.
        const endedElsewhere = Boolean(state?.live?.elsewhere && !live?.running);
        updateLiveStrip(live);
        if (state) state.live = live;
        if (endedElsewhere) await refreshState();
        setFreecamRunning(Boolean(live && live.running));
      } catch (_) {}
    }
  }

  function openModal() {
    $("#modalBackdrop").classList.remove("hidden");
    $("#buildUrls").focus();
  }
  function closeModal() { $("#modalBackdrop").classList.add("hidden"); }

  function wireStatic() {
    $$("#nav .nav-item").forEach((btn) => {
      btn.onclick = () => { current = btn.dataset.view; updateNav(); updateTopbar(); renderView(); };
    });
    const sidebarKit = $("#sidebarKit");
    if (sidebarKit) sidebarKit.onchange = () => call("set_test_kit", sidebarKit.value);
    const addKit = $("#sidebarAddKit"); if (addKit) addKit.onclick = () => call("add_kit");
    const remKit = $("#sidebarRemoveKit"); if (remKit) remKit.onclick = () => call("remove_kit");
    const refresh = $("#refreshBtn"); if (refresh) refresh.onclick = () => { refreshState(); if (["freecam", "results", "benchmarks"].includes(current)) loadFreecam(); };
    const modalClose = $("#modalClose"); if (modalClose) modalClose.onclick = closeModal;
    const cancel = $("#cancelModal"); if (cancel) cancel.onclick = closeModal;
    const backdrop = $("#modalBackdrop"); if (backdrop) backdrop.onclick = (e) => { if (e.target === backdrop) closeModal(); };
    const submit = $("#submitUrls");
    if (submit) submit.onclick = async () => {
      const text = $("#buildUrls").value.trim();
      const beforeSlugs = new Set(((state && state.builds) || []).map((card) => card && card.slug).filter(Boolean));
      const result = await call("add_builds", text);
      if (result && result.ok) {
        const addedCard = ((state && state.builds) || []).find((card) => card && card.slug && !beforeSlugs.has(card.slug));
        if (addedCard) selectedBuildSlug = addedCard.slug;
        closeModal();
        $("#buildUrls").value = "";
        current = "benchmarks";
        updateNav();
        updateTopbar();
        renderView();
      }
    };
    const impExe = $("#importExe"); if (impExe) impExe.onclick = () => call("import_local_build", false);
    const impFolder = $("#importFolder"); if (impFolder) impFolder.onclick = () => call("import_local_build", true);
    const cardClose = $("#runCardClose"); if (cardClose) cardClose.onclick = () => $("#runCard").classList.add("hidden");
    const cardFolder = $("#runCardFolder"); if (cardFolder) cardFolder.onclick = () => openResultZip(completedZip, true);
    const cardZip = $("#runCardZip"); if (cardZip) cardZip.onclick = () => openResultZip(completedZip, false);
    const cardView = $("#runCardView"); if (cardView) cardView.onclick = viewCompletedRun;
    document.addEventListener("keydown", (e) => { if (e.key === "Escape") closeModal(); });
    document.addEventListener("contextmenu", (e) => {
      if (!e.target.closest("input, textarea, [contenteditable='true']")) {
        e.preventDefault();
      }
    });
  }

  window.previewShowView = (view) => {
    current = view;
    updateNav();
    updateTopbar();
    renderView();
  };

  window.previewApplyTheme = (name) => {
    const themes = (state && Array.isArray(state.themes)) ? state.themes : [];
    const match = themes.find((t) => t.id === name || t.name === name);
    applyTheme(match || name);
    if (state && state.settings && match) state.settings.theme = match.id;
    const sel = $("#settingsTheme");
    if (sel && match) sel.value = match.id;
  };

  async function loadPcSpec() {
    if (!isTauri()) return;
    try { pcSpec = (await tauriInvoke("pc_spec")) || {}; } catch (_) { return; }
    const strip = $(".hardware-strip");
    if (strip) strip.outerHTML = renderHardwareStrip();
  }

  async function initState() {
    setStatus("Connecting...");
    wireTauriEvents();
    loadPcSpec();
    try {
      state = await api().get_state();
      renderAll();
      setStatus(state.status || "Ready");
      if (state.load_error) { toast(state.load_error); showBenchNotice(state.load_error); }
    } catch (err) {
      setStatus("Load error: " + String(err));
    }
    setInterval(pollLive, 1000);
  }

  window.addEventListener("pywebviewready", initState);

  document.addEventListener("DOMContentLoaded", () => {
    applyTheme("Dora");
    wireStatic();
    if (isTauri()) {
      initState();
    } else if (window.pywebview && window.pywebview.api) {
      window.dispatchEvent(new Event("pywebviewready"));
    } else {
      setStatus("Waiting for Meridian bridge...");
    }
  });
})();
