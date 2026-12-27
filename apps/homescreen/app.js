(function () {
  "use strict";

  var rf = globalThis.redfin || null;

  var FALLBACK_APPS = [
    {
      id: "settings",
      name: "Settings",
      short_name: "Settings",
      category: "system",
      theme_color: "#ff4d5a",
      system_app: true
    },
    {
      id: "browser",
      name: "Browser",
      short_name: "Browser",
      category: "internet",
      theme_color: "#38bdf8",
      system_app: false
    },
    {
      id: "dialer",
      name: "Dialer",
      short_name: "Dialer",
      category: "communication",
      theme_color: "#34d399",
      system_app: false
    }
  ];

  var ICONS = {
    settings: '<svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="3.2" fill="none" stroke="currentColor" stroke-width="2"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09a1.65 1.65 0 0 0-1-1.51 1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09a1.65 1.65 0 0 0 1.51-1 1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9c.26.6.85 1 1.51 1H21a2 2 0 1 1 0 4h-.09c-.66 0-1.25.4-1.51 1z" fill="none" stroke="currentColor" stroke-width="1.6"/></svg>',
    browser: '<svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="9" fill="none" stroke="currentColor" stroke-width="2"/><ellipse cx="12" cy="12" rx="4" ry="9" fill="none" stroke="currentColor" stroke-width="1.8"/><line x1="3.5" y1="12" x2="20.5" y2="12" stroke="currentColor" stroke-width="1.8"/></svg>',
    dialer: '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6.6 10.8a15.2 15.2 0 0 0 6.6 6.6l2.2-2.2a1 1 0 0 1 1-.24c1.1.36 2.3.56 3.6.56a1 1 0 0 1 1 1V20a1 1 0 0 1-1 1A17 17 0 0 1 3 4a1 1 0 0 1 1-1h3.5a1 1 0 0 1 1 1c0 1.3.2 2.5.56 3.6a1 1 0 0 1-.25 1z" fill="currentColor"/></svg>'
  };

  var el = {
    clock: document.getElementById("clock"),
    date: document.getElementById("date"),
    linkPill: document.getElementById("link-pill"),
    linkLabel: document.getElementById("link-label"),
    statusCard: document.getElementById("status-card"),
    boardName: document.getElementById("board-name"),
    boardSub: document.getElementById("board-sub"),
    mBatt: document.getElementById("m-batt"),
    mWifi: document.getElementById("m-wifi"),
    mCell: document.getElementById("m-cell"),
    mMods: document.getElementById("m-mods"),
    appsCount: document.getElementById("apps-count"),
    appGrid: document.getElementById("app-grid")
  };

  var state = {
    connected: false,
    apps: FALLBACK_APPS.slice()
  };

  function appUrl(appId) {
    var host = location.hostname || "";
    var proto = location.protocol === "https:" ? "https:" : "http:";
    if (host.endsWith(".localhost")) {
      var port = location.port ? ":" + location.port : "";
      return proto + "//" + encodeURIComponent(appId) + ".localhost" + port + "/";
    }
    return "/apps/" + encodeURIComponent(appId) + "/";
  }

  function launchApp(appId) {
    if (!appId) return;
    if (window.parent && window.parent !== window) {
      window.parent.postMessage({ type: "redfin:launch", appId: appId }, "*");
    } else {
      location.href = appUrl(appId);
    }
  }

  function withTimeout(promise, ms) {
    return new Promise(function (resolve, reject) {
      var done = false;
      var timer = setTimeout(function () {
        if (!done) {
          done = true;
          reject(new Error("timeout"));
        }
      }, ms || 2800);
      Promise.resolve(promise).then(
        function (v) {
          if (!done) {
            done = true;
            clearTimeout(timer);
            resolve(v);
          }
        },
        function (e) {
          if (!done) {
            done = true;
            clearTimeout(timer);
            reject(e);
          }
        }
      );
    });
  }

  function setOnline(online) {
    state.connected = Boolean(online);
    el.linkPill.className = "link-pill " + (state.connected ? "online" : "offline");
    el.linkLabel.textContent = state.connected ? "Connected" : "Offline";
  }

  function updateClock() {
    var now = new Date();
    el.clock.textContent =
      String(now.getHours()).padStart(2, "0") + ":" + String(now.getMinutes()).padStart(2, "0");
    try {
      el.date.textContent = now.toLocaleDateString(undefined, {
        weekday: "long",
        month: "long",
        day: "numeric"
      });
    } catch (_err) {
      el.date.textContent = now.toDateString();
    }
  }

  function renderApps(apps) {
    var filtered = (Array.isArray(apps) ? apps : []).filter(function (a) {
      return a && a.id && a.id !== "system" && a.id !== "homescreen" && a.id !== "setup";
    });
    if (filtered.length === 0) {
      filtered = FALLBACK_APPS.slice();
    }
    state.apps = filtered;
    el.appsCount.textContent = String(filtered.length);
    el.appGrid.innerHTML = "";

    filtered.forEach(function (app) {
      var btn = document.createElement("button");
      btn.type = "button";
      btn.className = "app-tile";
      btn.setAttribute("aria-label", app.name || app.id);

      var iconWrap = document.createElement("div");
      var known = Object.prototype.hasOwnProperty.call(ICONS, app.id);
      iconWrap.className = "app-icon-wrap " + (known ? app.id : "generic");
      if (known) {
        iconWrap.innerHTML = ICONS[app.id];
      } else {
        if (app.theme_color && /^#[0-9a-fA-F]{3,8}$/.test(app.theme_color)) {
          iconWrap.style.background = app.theme_color;
        }
        var mono = document.createElement("span");
        mono.className = "app-monogram";
        mono.textContent = String(app.short_name || app.name || app.id).slice(0, 1).toUpperCase();
        iconWrap.appendChild(mono);
      }

      var label = document.createElement("div");
      label.className = "app-label";
      label.textContent = app.short_name || app.name || app.id;

      btn.appendChild(iconWrap);
      btn.appendChild(label);

      if (app.category) {
        var cat = document.createElement("div");
        cat.className = "app-cat";
        cat.textContent = app.category;
        btn.appendChild(cat);
      }

      btn.addEventListener("click", function () {
        launchApp(app.id);
      });
      el.appGrid.appendChild(btn);
    });
  }

  function applyAccent(hex) {
    if (hex && /^#[0-9a-fA-F]{3,8}$/.test(hex)) {
      document.documentElement.style.setProperty("--accent", hex);
    }
  }

  async function fetchHealth() {
    try {
      var res = await fetch("/api/health", { cache: "no-store" });
      if (!res.ok) return;
      var data = await res.json();
      var board = data.board || data.target || "Redfin";
      var arch = data.arch || "";
      el.boardName.textContent = board + (arch ? " · " + arch : "");
      el.boardSub.textContent = data.version
        ? "Project Redfin v" + data.version + " · api-daemon ok"
        : "Project Redfin · api-daemon healthy";
    } catch (_err) {
      el.boardSub.textContent = "Standalone preview · api-daemon offline";
    }
  }

  async function refreshAll() {
    if (!rf) return;

    try {
      if (rf.apps && typeof rf.apps.list === "function") {
        var list = await withTimeout(rf.apps.list(), 2500);
        if (Array.isArray(list)) {
          renderApps(list);
          setOnline(true);
        }
      }
    } catch (_err) {}

    try {
      if (rf.power && typeof rf.power.getBattery === "function") {
        var b = await withTimeout(rf.power.getBattery(), 2500);
        if (b && typeof b.level === "number") {
          el.mBatt.textContent = Math.round(b.level) + "%" + (b.charging ? " ⚡" : "");
          setOnline(true);
        }
      }
    } catch (_err) {}

    try {
      if (rf.wifi && typeof rf.wifi.getStatus === "function") {
        var w = await withTimeout(rf.wifi.getStatus(), 2500);
        if (w) {
          el.mWifi.textContent = w.enabled ? (w.ssid || w.state || "On") : "Off";
          setOnline(true);
        }
      }
    } catch (_err) {}

    try {
      if (rf.modem && typeof rf.modem.getStatus === "function") {
        var m = await withTimeout(rf.modem.getStatus(), 2500);
        if (m) {
          el.mCell.textContent = m.enabled
            ? (m.operator_name || m.network_type || "Ready")
            : "Off";
          setOnline(true);
        }
      }
    } catch (_err) {}

    try {
      if (rf.modules && typeof rf.modules.list === "function") {
        var mods = await withTimeout(rf.modules.list(), 2500);
        if (Array.isArray(mods)) {
          var running = mods.filter(function (x) { return x && x.running; }).length;
          el.mMods.textContent = running + " / " + mods.length;
          setOnline(true);
        }
      }
    } catch (_err) {}

    try {
      if (rf.settings && typeof rf.settings.get === "function") {
        var accent = await withTimeout(rf.settings.get("theme.accent"), 2000);
        if (typeof accent === "string") applyAccent(accent);
      }
    } catch (_err) {}
  }

  function wireEvents() {
    el.statusCard.addEventListener("click", function () { launchApp("settings"); });
    el.statusCard.addEventListener("keydown", function (ev) {
      if (ev.key === "Enter" || ev.key === " ") {
        ev.preventDefault();
        launchApp("settings");
      }
    });

    document.querySelectorAll(".dock-btn").forEach(function (btn) {
      btn.addEventListener("click", function () {
        launchApp(btn.getAttribute("data-app"));
      });
    });

    window.addEventListener("message", function (ev) {
      if (ev && ev.data && ev.data.type === "redfin:theme" && ev.data.accent) {
        applyAccent(ev.data.accent);
      }
    });

    if (rf && typeof rf.on === "function") {
      rf.on("__open", function () {
        setOnline(true);
        refreshAll();
      });
      rf.on("__close", function () { setOnline(false); });
      rf.on("__error", function () { setOnline(false); });

      if (rf.power && typeof rf.power.on === "function") {
        rf.power.on("battery_changed", function (b) {
          if (b && typeof b.level === "number") {
            el.mBatt.textContent = Math.round(b.level) + "%" + (b.charging ? " ⚡" : "");
          }
        });
      }
      if (rf.wifi && typeof rf.wifi.on === "function") {
        rf.wifi.on("status_changed", function (w) {
          if (w) el.mWifi.textContent = w.enabled ? (w.ssid || w.state || "On") : "Off";
        });
      }
      if (rf.modem && typeof rf.modem.on === "function") {
        rf.modem.on("status_changed", function (m) {
          if (m) el.mCell.textContent = m.enabled ? (m.operator_name || m.network_type || "Ready") : "Off";
        });
      }
      if (rf.apps && typeof rf.apps.on === "function") {
        rf.apps.on("installed", refreshAll);
        rf.apps.on("uninstalled", refreshAll);
      }
      if (rf.modules && typeof rf.modules.on === "function") {
        rf.modules.on("state_changed", refreshAll);
      }
      try {
        if (rf.session && typeof rf.session.connect === "function") {
          rf.session.connect();
        }
      } catch (_err) {}
    }
  }

  function init() {
    updateClock();
    setInterval(updateClock, 10000);
    renderApps(FALLBACK_APPS);
    wireEvents();
    fetchHealth();
    refreshAll();
    setInterval(fetchHealth, 20000);
    setInterval(refreshAll, 15000);
  }

  init();
})();
