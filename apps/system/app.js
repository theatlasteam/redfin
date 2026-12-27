(function () {
  "use strict";

  var rf = globalThis.redfin || null;
  var HOME_APP = "homescreen";
  var KNOWN_NAMES = {
    homescreen: "Home",
    settings: "Settings",
    browser: "Browser",
    dialer: "Dialer",
    setup: "Setup"
  };

  var state = {
    connected: false,
    board: "Redfin",
    arch: "",
    battery: null,
    wifi: null,
    modem: null,
    appsCatalog: {},
    openApps: new Map(),
    history: [],
    activeApp: null,
    lowBattWarned: false,
    locked: false,
    ftuActive: false,
    lockType: "None (swipe)",
    lockSecret: "",
    pinEntry: ""
  };

  var el = {
    shell: document.getElementById("shell"),
    sbTime: document.getElementById("sb-time"),
    sbConnDot: document.getElementById("sb-conn-dot"),
    sbBadge: document.getElementById("sb-badge"),
    sbWifi: document.getElementById("sb-wifi"),
    sbWifiText: document.getElementById("sb-wifi-text"),
    sbCell: document.getElementById("sb-cell"),
    sbBatt: document.getElementById("sb-battery"),
    sbBattFill: document.getElementById("sb-batt-fill"),
    sbBattBolt: document.getElementById("sb-batt-bolt"),
    sbBattText: document.getElementById("sb-batt-text"),
    statusBar: document.getElementById("status-bar"),
    statusShade: document.getElementById("status-shade"),
    shadeClose: document.getElementById("shade-close"),
    shadeBoard: document.getElementById("shade-board"),
    shadeSub: document.getElementById("shade-sub"),
    shadeWifi: document.getElementById("shade-wifi"),
    shadeCell: document.getElementById("shade-cell"),
    shadeBatt: document.getElementById("shade-batt"),
    shadeApps: document.getElementById("shade-apps"),
    shadeSettingsBtn: document.getElementById("shade-settings-btn"),
    shadeLockBtn: document.getElementById("shade-lock-btn"),
    toastHost: document.getElementById("toast-host"),
    viewport: document.getElementById("viewport"),
    switcher: document.getElementById("switcher"),
    switcherBackdrop: document.getElementById("switcher-backdrop"),
    switcherList: document.getElementById("switcher-list"),
    switcherClearBtn: document.getElementById("switcher-clear-btn"),
    navBack: document.getElementById("nav-back"),
    navHome: document.getElementById("nav-home"),
    navRecents: document.getElementById("nav-recents"),
    navRecentsCount: document.getElementById("nav-recents-count"),
    navLock: document.getElementById("nav-lock"),
    ftuOverlay: document.getElementById("ftu-overlay"),
    ftuFrame: document.getElementById("ftu-frame"),
    lockscreen: document.getElementById("lockscreen"),
    lockTime: document.getElementById("lock-time"),
    lockDate: document.getElementById("lock-date"),
    lockMeta: document.getElementById("lock-meta"),
    lockPillText: document.getElementById("lock-pill-text"),
    lockPinPanel: document.getElementById("lock-pin-panel"),
    lockPinHint: document.getElementById("lock-pin-hint"),
    lockPinDots: document.getElementById("lock-pin-dots"),
    lockPinPad: document.getElementById("lock-pin-pad"),
    lockSwipeBottom: document.getElementById("lock-swipe-bottom"),
    unlockBtn: document.getElementById("unlock-btn")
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

  function withTimeout(promise, ms) {
    return new Promise(function (resolve, reject) {
      var done = false;
      var timer = setTimeout(function () {
        if (!done) {
          done = true;
          reject(new Error("RPC timeout"));
        }
      }, ms || 3500);
      Promise.resolve(promise).then(
        function (val) {
          if (!done) {
            done = true;
            clearTimeout(timer);
            resolve(val);
          }
        },
        function (err) {
          if (!done) {
            done = true;
            clearTimeout(timer);
            reject(err);
          }
        }
      );
    });
  }

  function isPinLockEnabled() {
    return (
      typeof state.lockType === "string" &&
      state.lockType.indexOf("PIN") === 0 &&
      typeof state.lockSecret === "string" &&
      state.lockSecret.length >= 4
    );
  }

  function showFtu(show) {
    state.ftuActive = Boolean(show);
    el.shell.classList.toggle("ftu-active", state.ftuActive);
    el.ftuOverlay.classList.toggle("hidden", !state.ftuActive);
    el.ftuOverlay.setAttribute("aria-hidden", state.ftuActive ? "false" : "true");
    if (state.ftuActive) {
      el.ftuFrame.src = appUrl("setup");
      toggleShade(false);
      toggleSwitcher(false);
      setLocked(false);
    } else {
      el.ftuFrame.src = "about:blank";
    }
  }

  function applyAccent(hex) {
    if (!hex || typeof hex !== "string" || !/^#[0-9a-fA-F]{3,8}$/.test(hex)) {
      return;
    }
    document.documentElement.style.setProperty("--accent", hex);
    state.openApps.forEach(function (entry) {
      try {
        if (entry.iframe && entry.iframe.contentWindow) {
          entry.iframe.contentWindow.postMessage({ type: "redfin:theme", accent: hex }, "*");
        }
      } catch (_err) {}
    });
  }

  function showToast(title, body, kind) {
    var node = document.createElement("div");
    node.className = "toast" + (kind ? " " + kind : "");
    var t = document.createElement("div");
    t.className = "toast-title";
    t.textContent = String(title || "System");
    node.appendChild(t);
    if (body) {
      var b = document.createElement("div");
      b.className = "toast-body";
      b.textContent = String(body);
      node.appendChild(b);
    }
    el.toastHost.appendChild(node);
    while (el.toastHost.children.length > 3) {
      el.toastHost.removeChild(el.toastHost.firstChild);
    }
    setTimeout(function () {
      if (node.parentNode) {
        node.parentNode.removeChild(node);
      }
    }, 3600);
  }

  function updateClock() {
    var now = new Date();
    var hh = String(now.getHours()).padStart(2, "0");
    var mm = String(now.getMinutes()).padStart(2, "0");
    var timeStr = hh + ":" + mm;
    el.sbTime.textContent = timeStr;
    el.lockTime.textContent = timeStr;
    try {
      el.lockDate.textContent = now.toLocaleDateString(undefined, {
        weekday: "long",
        day: "numeric",
        month: "long"
      });
    } catch (_err) {
      el.lockDate.textContent = now.toDateString();
    }
  }

  function renderStatus() {
    el.sbConnDot.className = "conn-dot " + (state.connected ? "online" : "offline");

    var carrier = state.modem && state.modem.operator_name ? state.modem.operator_name : "";
    var badge = carrier || state.board || "Redfin";
    el.sbBadge.textContent = badge;
    el.shadeBoard.textContent = "Project Redfin · " + (state.board || "device");
    el.shadeSub.textContent = state.connected
      ? "api-daemon connected" + (state.arch ? " (" + state.arch + ")" : "")
      : "Offline — waiting for api-daemon…";

    var wifi = state.wifi;
    el.sbWifi.classList.remove("wifi-on", "wifi-mid", "wifi-weak", "dim");
    if (wifi && wifi.enabled) {
      var st = String(wifi.state || "").toLowerCase();
      var connected = st === "connected" || Boolean(wifi.ssid);
      if (connected) {
        el.sbWifi.classList.add("wifi-on");
        el.sbWifiText.textContent = wifi.ssid || "Wi-Fi";
        el.shadeWifi.textContent = (wifi.ssid || "Connected") + (wifi.ip_address ? " · " + wifi.ip_address : "");
      } else {
        el.sbWifi.classList.add("wifi-weak");
        el.sbWifiText.textContent = st || "On";
        el.shadeWifi.textContent = "Enabled (" + (st || "idle") + ")";
      }
    } else {
      el.sbWifi.classList.add("dim");
      el.sbWifiText.textContent = wifi ? "Off" : "—";
      el.shadeWifi.textContent = wifi ? "Disabled" : "Unavailable";
    }

    var modem = state.modem;
    var bars = 0;
    if (modem && modem.enabled) {
      bars = Math.max(0, Math.min(4, Number(modem.signal_bars || 0)));
      el.sbCell.className = "sb-item bars-" + bars;
      el.shadeCell.textContent = (modem.operator_name || modem.registration || "Ready") + " (" + bars + "/4)";
    } else {
      el.sbCell.className = "sb-item dim";
      el.shadeCell.textContent = modem ? "Radio Off" : "Unavailable";
    }

    var batt = state.battery;
    if (batt && typeof batt.level === "number") {
      var lvl = Math.max(0, Math.min(100, Math.round(batt.level)));
      var charging = Boolean(batt.charging);
      el.sbBattText.textContent = lvl + "%";
      el.sbBattFill.setAttribute("width", String(Math.max(1.5, (lvl / 100) * 17)));
      el.sbBatt.classList.toggle("low", lvl <= 15 && !charging);
      el.sbBatt.classList.toggle("charging", charging);
      el.sbBattBolt.classList.toggle("hidden", !charging);
      el.shadeBatt.textContent = lvl + "%" + (charging ? " · Charging" : "") + (batt.status ? " (" + batt.status + ")" : "");
      el.lockPillText.textContent = (state.board || "Redfin") + " · " + lvl + "%" + (charging ? " ⚡" : "");
      if (lvl <= 15 && !charging && !state.lowBattWarned) {
        state.lowBattWarned = true;
        showToast("Battery Low", lvl + "% remaining. Connect charger soon.", "warn");
      } else if (lvl > 20 || charging) {
        state.lowBattWarned = false;
      }
    } else {
      el.sbBattText.textContent = "--%";
      el.sbBattFill.setAttribute("width", "0");
      el.sbBattBolt.classList.add("hidden");
      el.shadeBatt.textContent = "Unavailable";
      el.lockPillText.textContent = (state.board || "Redfin") + " · Offline";
    }

    var lockLine = [state.board || "Redfin"];
    if (carrier) lockLine.push(carrier);
    if (wifi && wifi.ssid) lockLine.push("Wi-Fi: " + wifi.ssid);
    el.lockMeta.textContent = lockLine.join(" · ");
    el.shadeApps.textContent = String(state.openApps.size);
    el.navRecentsCount.textContent = String(Math.max(1, state.openApps.size));
  }

  function renderLockPinDots() {
    var targetLen = Math.max(4, state.lockSecret.length);
    el.lockPinDots.innerHTML = "";
    for (var i = 0; i < targetLen; i++) {
      var dot = document.createElement("div");
      dot.className = "lp-dot" + (i < state.pinEntry.length ? " filled" : "");
      el.lockPinDots.appendChild(dot);
    }
  }

  function setLocked(locked) {
    state.locked = Boolean(locked);
    state.pinEntry = "";
    el.lockscreen.style.transform = "";
    el.lockscreen.style.opacity = "";
    el.lockscreen.classList.toggle("hidden", !state.locked);
    el.lockscreen.setAttribute("aria-hidden", state.locked ? "false" : "true");

    if (state.locked) {
      var pinMode = isPinLockEnabled();
      el.lockPinPanel.classList.toggle("hidden", !pinMode);
      el.lockSwipeBottom.classList.toggle("hidden", pinMode);
      el.lockPinHint.textContent = "Enter PIN to unlock";
      el.lockPinHint.classList.remove("error");
      if (pinMode) renderLockPinDots();
      toggleShade(false);
      toggleSwitcher(false);
    }
  }

  function updateSwitcher() {
    el.switcherList.innerHTML = "";
    if (state.openApps.size === 0) {
      var empty = document.createElement("div");
      empty.className = "sw-empty";
      empty.textContent = "No open apps";
      el.switcherList.appendChild(empty);
      return;
    }
    state.openApps.forEach(function (entry) {
      var card = document.createElement("div");
      card.className = "sw-card" + (entry.id === state.activeApp ? " active" : "");
      var top = document.createElement("div");
      top.className = "sw-card-top";
      var name = document.createElement("div");
      name.className = "sw-card-name";
      name.textContent = entry.name;
      top.appendChild(name);

      if (entry.id !== HOME_APP) {
        var closeBtn = document.createElement("button");
        closeBtn.className = "sw-close";
        closeBtn.type = "button";
        closeBtn.textContent = "×";
        closeBtn.setAttribute("aria-label", "Close " + entry.name);
        closeBtn.addEventListener("click", function (ev) {
          ev.stopPropagation();
          closeApp(entry.id);
        });
        top.appendChild(closeBtn);
      }

      var sub = document.createElement("div");
      sub.className = "sw-card-id";
      sub.textContent = entry.id === state.activeApp ? "Active · " + entry.id : entry.id;

      card.appendChild(top);
      card.appendChild(sub);
      card.addEventListener("click", function () {
        launchApp(entry.id);
        toggleSwitcher(false);
      });
      el.switcherList.appendChild(card);
    });
  }

  function toggleShade(force) {
    if (state.ftuActive) return;
    var open = typeof force === "boolean" ? force : el.statusShade.classList.contains("hidden");
    el.statusShade.classList.toggle("hidden", !open);
    el.statusShade.setAttribute("aria-hidden", open ? "false" : "true");
    if (open) toggleSwitcher(false);
  }

  function toggleSwitcher(force) {
    if (state.ftuActive) return;
    var open = typeof force === "boolean" ? force : el.switcher.classList.contains("hidden");
    if (open) {
      updateSwitcher();
      toggleShade(false);
    }
    el.switcher.classList.toggle("hidden", !open);
    el.switcher.setAttribute("aria-hidden", open ? "false" : "true");
  }

  function launchApp(appId, opts) {
    var id = String(appId || "").trim();
    if (id === "setup") {
      showFtu(true);
      return;
    }
    if (!id || id === "system") id = HOME_APP;
    var url = (opts && opts.url) || appUrl(id);
    var entry = state.openApps.get(id);

    if (!entry) {
      var iframe = document.createElement("iframe");
      iframe.className = "app-frame";
      iframe.src = url;
      iframe.title = (state.appsCatalog[id] && state.appsCatalog[id].name) || KNOWN_NAMES[id] || id;
      iframe.setAttribute("allow", "fullscreen; clipboard-read; clipboard-write");
      el.viewport.appendChild(iframe);
      entry = {
        id: id,
        name: iframe.title,
        url: url,
        iframe: iframe
      };
      state.openApps.set(id, entry);
    } else if (opts && opts.url && entry.url !== opts.url) {
      entry.url = opts.url;
      entry.iframe.src = opts.url;
    }

    if (state.activeApp && state.activeApp !== id) {
      state.history.push(state.activeApp);
      if (state.history.length > 16) state.history.shift();
    }

    state.openApps.forEach(function (item) {
      item.iframe.classList.toggle("active", item.id === id);
    });
    state.activeApp = id;
    toggleShade(false);
    toggleSwitcher(false);
    renderStatus();
  }

  function closeApp(appId) {
    if (!state.openApps.has(appId) || appId === HOME_APP) return;
    var entry = state.openApps.get(appId);
    if (entry && entry.iframe && entry.iframe.parentNode) {
      entry.iframe.parentNode.removeChild(entry.iframe);
    }
    state.openApps.delete(appId);
    state.history = state.history.filter(function (item) { return item !== appId; });
    if (state.activeApp === appId) {
      var next = state.history.pop() || HOME_APP;
      launchApp(next);
    }
    updateSwitcher();
    renderStatus();
  }

  function goBack() {
    if (state.ftuActive) return;
    if (!el.statusShade.classList.contains("hidden")) {
      toggleShade(false);
      return;
    }
    if (!el.switcher.classList.contains("hidden")) {
      toggleSwitcher(false);
      return;
    }
    while (state.history.length > 0) {
      var prev = state.history.pop();
      if (prev && state.openApps.has(prev) && prev !== state.activeApp) {
        state.openApps.forEach(function (item) {
          item.iframe.classList.toggle("active", item.id === prev);
        });
        state.activeApp = prev;
        renderStatus();
        return;
      }
    }
    if (state.activeApp !== HOME_APP) {
      launchApp(HOME_APP);
    }
  }

  async function fetchHealth() {
    try {
      var res = await fetch("/api/health", { cache: "no-store" });
      if (!res.ok) return;
      var data = await res.json();
      if (data.board) state.board = data.board;
      if (data.target) state.board = data.target;
      if (data.arch) state.arch = data.arch;
      renderStatus();
    } catch (_err) {}
  }

  async function checkSetupAndLock() {
    var params = new URLSearchParams(location.search || "");
    var skipSetup = params.get("skip_setup") === "1";

    if (rf && rf.settings && typeof rf.settings.get === "function") {
      try {
        var lockType = await withTimeout(rf.settings.get("lock.type"), 1800);
        if (typeof lockType === "string") state.lockType = lockType;
      } catch (_err) {}
      try {
        var lockSecret = await withTimeout(rf.settings.get("lock.secret"), 1800);
        if (typeof lockSecret === "string") state.lockSecret = lockSecret;
      } catch (_err) {}
      try {
        var accent = await withTimeout(rf.settings.get("theme.accent"), 1800);
        if (typeof accent === "string") applyAccent(accent);
      } catch (_err) {}
    }

    if (skipSetup) {
      showFtu(false);
      if (params.get("locked") === "1") setLocked(true);
      return;
    }

    if (!rf || !rf.settings || typeof rf.settings.get !== "function") {
      showFtu(true);
      return;
    }

    try {
      var done = await withTimeout(rf.settings.get("setup.completed"), 2000);
      if (done === true) {
        showFtu(false);
        if (params.get("locked") === "1") setLocked(true);
      } else {
        showFtu(true);
      }
    } catch (_err) {
      showFtu(true);
    }
  }

  async function refreshTelemetry() {
    if (!rf) return;
    try {
      if (rf.power && typeof rf.power.getBattery === "function") {
        var b = await withTimeout(rf.power.getBattery(), 2500);
        if (b && typeof b === "object") state.battery = b;
        state.connected = true;
      }
    } catch (_err) {}
    try {
      if (rf.wifi && typeof rf.wifi.getStatus === "function") {
        var w = await withTimeout(rf.wifi.getStatus(), 2500);
        if (w && typeof w === "object") state.wifi = w;
        state.connected = true;
      }
    } catch (_err) {}
    try {
      if (rf.modem && typeof rf.modem.getStatus === "function") {
        var m = await withTimeout(rf.modem.getStatus(), 2500);
        if (m && typeof m === "object") state.modem = m;
        state.connected = true;
      }
    } catch (_err) {}
    try {
      if (rf.apps && typeof rf.apps.list === "function") {
        var list = await withTimeout(rf.apps.list(), 2500);
        if (Array.isArray(list)) {
          list.forEach(function (app) {
            if (app && app.id) {
              state.appsCatalog[app.id] = app;
              var open = state.openApps.get(app.id);
              if (open && app.name) open.name = app.name;
            }
          });
        }
      }
    } catch (_err) {}
    renderStatus();
  }

  function wireSdkEvents() {
    if (!rf || typeof rf.on !== "function") return;
    rf.on("__open", function () {
      var wasOffline = !state.connected;
      state.connected = true;
      renderStatus();
      refreshTelemetry();
      if (wasOffline) {
        showToast("System Online", "Connected to redfin-api-daemon", "ok");
      }
    });
    rf.on("__close", function () {
      state.connected = false;
      renderStatus();
    });
    rf.on("__error", function () {
      state.connected = false;
      renderStatus();
    });
    if (rf.power && typeof rf.power.on === "function") {
      rf.power.on("battery_changed", function (info) {
        if (info && typeof info === "object") {
          state.battery = info;
          renderStatus();
        }
      });
    }
    if (rf.wifi && typeof rf.wifi.on === "function") {
      var lastWifiSsid = null;
      rf.wifi.on("status_changed", function (st) {
        if (!st || typeof st !== "object") return;
        state.wifi = st;
        renderStatus();
        var ssid = st.ssid || null;
        if (ssid && ssid !== lastWifiSsid) {
          showToast("Wi-Fi Connected", ssid + (st.ip_address ? " · " + st.ip_address : ""), "ok");
        }
        lastWifiSsid = ssid;
      });
    }
    if (rf.modem && typeof rf.modem.on === "function") {
      rf.modem.on("status_changed", function (st) {
        if (st && typeof st === "object") {
          state.modem = st;
          renderStatus();
        }
      });
      rf.modem.on("sms_received", function (msg) {
        if (msg && msg.sender) {
          showToast("SMS from " + msg.sender, msg.body || "New message", "");
        }
      });
    }
    if (rf.modules && typeof rf.modules.on === "function") {
      rf.modules.on("state_changed", function (mod) {
        if (mod && mod.id) {
          showToast("Module Updated", mod.id + " is now " + (mod.running ? "running" : "stopped"), mod.running ? "ok" : "warn");
        }
      });
    }
    if (rf.apps && typeof rf.apps.on === "function") {
      rf.apps.on("launched", function (id) {
        if (typeof id === "string" && id !== "system") {
          launchApp(id);
        }
      });
    }
    if (rf.settings && typeof rf.settings.on === "function") {
      rf.settings.on("changed", function (payload) {
        if (!payload || typeof payload !== "object") return;
        if (payload.key === "theme.accent" && typeof payload.value === "string") {
          applyAccent(payload.value);
        } else if (payload.key === "lock.type" && typeof payload.value === "string") {
          state.lockType = payload.value;
        } else if (payload.key === "lock.secret" && typeof payload.value === "string") {
          state.lockSecret = payload.value;
        } else if (payload.key === "setup.completed" && payload.value === true && state.ftuActive) {
          showFtu(false);
          launchApp(HOME_APP);
        }
      });
    }
    try {
      if (rf.session && typeof rf.session.connect === "function") {
        rf.session.connect();
      }
    } catch (_err) {}
  }

  function wireUi() {
    el.statusBar.addEventListener("click", function () { toggleShade(); });
    el.statusBar.addEventListener("keydown", function (ev) {
      if (ev.key === "Enter" || ev.key === " ") {
        ev.preventDefault();
        toggleShade();
      }
    });
    el.shadeClose.addEventListener("click", function () { toggleShade(false); });
    el.statusShade.addEventListener("click", function (ev) {
      if (ev.target === el.statusShade) toggleShade(false);
    });
    el.shadeSettingsBtn.addEventListener("click", function () {
      launchApp("settings");
    });
    el.shadeLockBtn.addEventListener("click", function () {
      setLocked(true);
    });

    el.navBack.addEventListener("click", goBack);
    el.navHome.addEventListener("click", function () { launchApp(HOME_APP); });
    el.navRecents.addEventListener("click", function () { toggleSwitcher(); });
    el.navLock.addEventListener("click", function () { setLocked(true); });

    el.switcherBackdrop.addEventListener("click", function () { toggleSwitcher(false); });
    el.switcherClearBtn.addEventListener("click", function () {
      Array.from(state.openApps.keys()).forEach(function (id) {
        if (id !== HOME_APP) closeApp(id);
      });
      launchApp(HOME_APP);
    });

    // Lockscreen PIN keypad
    el.lockPinPad.querySelectorAll(".lp-key").forEach(function (btn) {
      btn.addEventListener("click", function () {
        var key = btn.getAttribute("data-key");
        if (key === "clear") {
          state.pinEntry = "";
          el.lockPinHint.textContent = "Enter PIN to unlock";
          el.lockPinHint.classList.remove("error");
        } else if (key === "back") {
          state.pinEntry = state.pinEntry.slice(0, -1);
        } else if (state.pinEntry.length < state.lockSecret.length) {
          state.pinEntry += key;
        }
        renderLockPinDots();

        if (state.pinEntry.length === state.lockSecret.length) {
          if (window.RedfinUI ? RedfinUI.verifySecret(state.pinEntry, state.lockSecret) : state.pinEntry === state.lockSecret) {
            setLocked(false);
          } else {
            el.lockPinHint.textContent = "Incorrect PIN — try again";
            el.lockPinHint.classList.add("error");
            el.lockPinDots.classList.remove("shake");
            void el.lockPinDots.offsetWidth;
            el.lockPinDots.classList.add("shake");
            setTimeout(function () {
              state.pinEntry = "";
              renderLockPinDots();
            }, 300);
          }
        }
      });
    });

    // Lockscreen swipe-up & tap unlock (when no PIN)
    el.unlockBtn.addEventListener("click", function () { setLocked(false); });
    var dragStartY = null;
    el.lockscreen.addEventListener("pointerdown", function (ev) {
      if (isPinLockEnabled()) return;
      dragStartY = ev.clientY;
    });
    el.lockscreen.addEventListener("pointermove", function (ev) {
      if (dragStartY === null) return;
      var dy = ev.clientY - dragStartY;
      if (dy < 0) {
        el.lockscreen.style.transform = "translateY(" + dy + "px)";
        el.lockscreen.style.opacity = String(Math.max(0.35, 1 + dy / 340));
      }
    });
    el.lockscreen.addEventListener("pointerup", function (ev) {
      if (dragStartY === null) return;
      var dy = ev.clientY - dragStartY;
      dragStartY = null;
      if (dy < -90) {
        setLocked(false);
      } else {
        el.lockscreen.style.transform = "";
        el.lockscreen.style.opacity = "";
      }
    });
    el.lockscreen.addEventListener("pointercancel", function () {
      dragStartY = null;
      el.lockscreen.style.transform = "";
      el.lockscreen.style.opacity = "";
    });

    // Messages from child iframes
    window.addEventListener("message", function (ev) {
      var data = ev && ev.data;
      if (!data || typeof data !== "object") return;
      if (data.type === "redfin:ftu-complete") {
        if (data.payload && typeof data.payload === "object") {
          if (typeof data.payload.lockType === "string") state.lockType = data.payload.lockType;
          if (typeof data.payload.lockSecret === "string") state.lockSecret = data.payload.lockSecret;
        }
        showFtu(false);
        launchApp(HOME_APP);
        showToast("Welcome to Redfin", "Setup complete", "ok");
      } else if (data.type === "redfin:launch" && data.appId) {
        launchApp(data.appId, data.url ? { url: data.url } : undefined);
      } else if (data.type === "redfin:home") {
        launchApp(HOME_APP);
      } else if (data.type === "redfin:back") {
        goBack();
      } else if (data.type === "redfin:lock") {
        setLocked(true);
      } else if (data.type === "redfin:toast") {
        showToast(data.title || "Notification", data.body || "", data.kind || "");
      } else if (data.type === "redfin:theme" && data.accent) {
        applyAccent(data.accent);
      }
    });
  }

  function init() {
    updateClock();
    setInterval(updateClock, 10000);
    wireUi();
    launchApp(HOME_APP);
    wireSdkEvents();
    checkSetupAndLock();
    fetchHealth();
    refreshTelemetry();
    setInterval(fetchHealth, 15000);
    setInterval(refreshTelemetry, 10000);
    renderStatus();
  }

  init();
})();
