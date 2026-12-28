(function () {
  "use strict";

  var rf = globalThis.redfin || null;
  var currentStep = 0;
  var totalSteps = 7;

  var lockMode = "choose"; // "choose" | "pin" | "pattern" | "password"
  var pendingSsid = "";
  var pinValue = "";
  var patternNodes = [];
  var wifiScanned = false;
  var wifiNetworks = [];
  var savingSetup = false;

  var state = {
    language: "English (US)",
    wifi: "Offline setup",
    wifiConnected: false,
    autoTime: true,
    clock24: true,
    timezone: "Europe / Moscow (UTC+3)",
    location: false,
    crashLogs: false,
    lockType: "None (swipe)",
    lockSecret: ""
  };

  var BOARD_LABELS = {
    cactus: "Xiaomi Redmi 6A · cactus",
    lavender: "Xiaomi Redmi Note 7 · lavender",
    "qemu-virt": "QEMU Virt",
    moneypenny: "Nokia Lumia 630 · moneypenny"
  };

  var pages = document.querySelectorAll(".step-page");
  var bars = document.querySelectorAll(".step-bar");
  var btnBack = document.getElementById("btnBack");
  var btnSkip = document.getElementById("btnSkip");
  var btnNext = document.getElementById("btnNext");
  var btnLabel = document.getElementById("btnLabel");

  var deviceChip = document.getElementById("deviceChip");
  var deviceChipText = document.getElementById("deviceChipText");

  var wifiList = document.getElementById("wifiList");
  var wifiRefreshBtn = document.getElementById("wifiRefreshBtn");
  var wifiDialog = document.getElementById("wifiDialog");
  var wifiDialogTitle = document.getElementById("wifiDialogTitle");
  var wifiDialogSub = document.getElementById("wifiDialogSub");
  var wifiDialogInput = document.getElementById("wifiDialogInput");
  var wifiDialogError = document.getElementById("wifiDialogError");
  var wifiDialogCancel = document.getElementById("wifiDialogCancel");
  var wifiDialogConnect = document.getElementById("wifiDialogConnect");

  var tzTrigger = document.getElementById("tzTrigger");
  var tzMenu = document.getElementById("tzMenu");
  var tzValue = document.getElementById("tzValue");

  var lockChoose = document.getElementById("lockChoose");
  var lockPinView = document.getElementById("lockPinView");
  var lockPatternView = document.getElementById("lockPatternView");
  var lockPasswordView = document.getElementById("lockPasswordView");
  var pinDots = document.querySelectorAll("#pinDots .pin-dot");
  var patternStatus = document.getElementById("patternStatus");
  var patternResetBtn = document.getElementById("patternResetBtn");
  var lockPassInput = document.getElementById("lockPassInput");

  function withTimeout(promise, ms) {
    return new Promise(function (resolve, reject) {
      var done = false;
      var timer = setTimeout(function () {
        if (!done) {
          done = true;
          reject(new Error("RPC timeout"));
        }
      }, ms || 4000);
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

  function systemUrl() {
    var host = location.hostname || "";
    var proto = location.protocol === "https:" ? "https:" : "http:";
    if (host.endsWith(".localhost")) {
      var port = location.port ? ":" + location.port : "";
      return proto + "//system.localhost" + port + "/?skip_setup=1";
    }
    return "/apps/system/?skip_setup=1";
  }

  function setPrimaryLabel(nextText) {
    if (btnLabel.textContent === nextText) return;
    btnLabel.classList.add("swapping");
    setTimeout(function () {
      btnLabel.textContent = nextText;
      btnLabel.classList.remove("swapping");
    }, 130);
  }

  function setLockSubview(mode) {
    lockMode = mode;
    [lockChoose, lockPinView, lockPatternView, lockPasswordView].forEach(function (v) {
      v.classList.remove("active");
    });
    if (mode === "choose") lockChoose.classList.add("active");
    if (mode === "pin") lockPinView.classList.add("active");
    if (mode === "pattern") lockPatternView.classList.add("active");
    if (mode === "password") {
      lockPasswordView.classList.add("active");
      setTimeout(function () { lockPassInput.focus(); }, 120);
    }
    updateFooterControls();
  }

  function updateFooterControls() {
    btnBack.classList.toggle("collapsed", currentStep === 0 || savingSetup);
    btnNext.disabled = savingSetup;

    if (currentStep === 2 && !state.wifiConnected) {
      btnSkip.textContent = "Skip Wi-Fi";
      btnSkip.classList.remove("collapsed");
      btnNext.disabled = true;
    } else if (currentStep === 5 && lockMode === "choose") {
      btnSkip.textContent = "Skip lock";
      btnSkip.classList.remove("collapsed");
      btnNext.disabled = true;
    } else {
      btnSkip.classList.add("collapsed");
    }

    if (currentStep === 0) {
      setPrimaryLabel("Get started");
    } else if (currentStep === 5 && lockMode === "pin") {
      setPrimaryLabel("Set PIN");
      btnNext.disabled = pinValue.length < 4;
    } else if (currentStep === 5 && lockMode === "pattern") {
      setPrimaryLabel("Set pattern");
      btnNext.disabled = patternNodes.length < 4;
    } else if (currentStep === 5 && lockMode === "password") {
      setPrimaryLabel("Set password");
      btnNext.disabled = lockPassInput.value.trim().length < 4;
    } else if (currentStep === totalSteps - 1) {
      setPrimaryLabel(savingSetup ? "Starting Redfin…" : "Launch Redfin");
    } else {
      setPrimaryLabel("Continue");
    }
  }

  function updateUI() {
    pages.forEach(function (page, idx) {
      page.classList.remove("active", "exit-left");
      if (idx === currentStep) page.classList.add("active");
      else if (idx < currentStep) page.classList.add("exit-left");
    });

    bars.forEach(function (bar, idx) {
      bar.classList.remove("active", "done");
      if (idx === currentStep) bar.classList.add("active");
      else if (idx < currentStep) bar.classList.add("done");
    });

    if (currentStep === 2 && !wifiScanned) {
      scanWifiNetworks();
    }
    if (currentStep === totalSteps - 1) {
      updateSummary();
    }
    updateFooterControls();
  }

  /* ---- Step 0: Device chip from /api/health ---- */
  async function loadDeviceInfo() {
    try {
      var res = await fetch("/api/health", { cache: "no-store" });
      if (!res.ok) return;
      var data = await res.json();
      var rawBoard = String(data.board || data.target || "").trim();
      var arch = String(data.arch || "").trim();
      var label = "";
      if (BOARD_LABELS[rawBoard]) {
        label = BOARD_LABELS[rawBoard];
        if (rawBoard === "qemu-virt" && arch) label += " · " + arch;
      } else if (rawBoard) {
        label = rawBoard + (arch ? " · " + arch : "");
      } else if (arch) {
        label = "Redfin · " + arch;
      }
      if (label) {
        deviceChipText.textContent = label;
        deviceChip.classList.remove("hidden");
      }
    } catch (_err) {
      // Offline preview: keep chip hidden cleanly.
    }
  }

  /* ---- Step 1: Language ---- */
  document.querySelectorAll("#langList .choice-row").forEach(function (row) {
    row.addEventListener("click", function () {
      document.querySelectorAll("#langList .choice-row").forEach(function (r) {
        r.classList.remove("selected");
        r.setAttribute("aria-checked", "false");
      });
      row.classList.add("selected");
      row.setAttribute("aria-checked", "true");
      state.language = row.getAttribute("data-val") || "English (US)";
    });
  });

  /* ---- Step 2: Live Wi-Fi Scan & Connect ---- */
  function isSecuredNetwork(sec) {
    var s = String(sec || "").trim().toLowerCase();
    return Boolean(s && s !== "open" && s !== "none");
  }

  function signalLabel(dbm) {
    var n = Number(dbm);
    if (!Number.isFinite(n)) return "";
    if (n >= -58) return "strong signal";
    if (n >= -72) return "good signal";
    return "weak signal";
  }

  function renderWifiEmpty(title, sub) {
    wifiList.innerHTML = "";
    var row = document.createElement("div");
    row.className = "choice-row empty-row";
    var text = document.createElement("div");
    text.className = "choice-text";
    var t = document.createElement("span");
    t.className = "choice-title";
    t.textContent = title;
    var s = document.createElement("span");
    s.className = "choice-sub";
    s.textContent = sub;
    text.appendChild(t);
    text.appendChild(s);
    row.appendChild(text);
    wifiList.appendChild(row);
  }

  function markWifiConnected(ssid) {
    state.wifi = ssid;
    state.wifiConnected = true;
    wifiList.querySelectorAll(".choice-row").forEach(function (r) {
      var sub = r.querySelector(".choice-sub");
      if (!sub) return;
      if (r.getAttribute("data-ssid") === ssid) {
        sub.textContent = "Connected";
        sub.classList.add("connected");
      } else if (sub.getAttribute("data-default")) {
        sub.textContent = sub.getAttribute("data-default");
        sub.classList.remove("connected");
      }
    });
    updateFooterControls();
  }

  function renderWifiList(nets) {
    var sorted = (Array.isArray(nets) ? nets.slice() : [])
      .filter(function (n) { return n && typeof n.ssid === "string" && n.ssid.trim().length > 0; })
      .sort(function (a, b) {
        return Number(b.signal_dbm || -100) - Number(a.signal_dbm || -100);
      });

    wifiNetworks = sorted;
    if (sorted.length === 0) {
      renderWifiEmpty(
        "No Wi-Fi networks found",
        "No Wi-Fi networks found — tap Skip Wi-Fi to continue offline"
      );
      return;
    }

    wifiList.innerHTML = "";
    sorted.forEach(function (net) {
      var ssid = net.ssid.trim();
      var locked = isSecuredNetwork(net.security);
      var sig = signalLabel(net.signal_dbm);
      var defaultSub = locked
        ? ((net.security || "WPA2") + (sig ? ", " + sig : ""))
        : ("Open network" + (sig ? ", " + sig : ""));
      var isConnected = Boolean(net.connected || (state.wifiConnected && state.wifi === ssid));

      var row = document.createElement("div");
      row.className = "choice-row";
      row.setAttribute("data-ssid", ssid);
      row.setAttribute("data-locked", String(locked));
      row.setAttribute("tabindex", "0");

      var text = document.createElement("div");
      text.className = "choice-text";
      var title = document.createElement("span");
      title.className = "choice-title";
      title.textContent = ssid;
      var sub = document.createElement("span");
      sub.className = "choice-sub" + (isConnected ? " connected" : "");
      sub.setAttribute("data-default", defaultSub);
      sub.textContent = isConnected ? "Connected" : defaultSub;
      text.appendChild(title);
      text.appendChild(sub);

      var trailing = document.createElement("div");
      trailing.className = "row-trailing";
      if (locked) {
        trailing.innerHTML =
          '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' +
          '<rect x="3" y="11" width="18" height="11" rx="2" ry="2"></rect>' +
          '<path d="M7 11V7a5 5 0 0 1 10 0v4"></path></svg>';
      } else {
        trailing.innerHTML =
          '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' +
          '<path d="M5 12.55a11 11 0 0 1 14.08 0"></path>' +
          '<path d="M8.53 16.11a6 6 0 0 1 6.95 0"></path>' +
          '<line x1="12" y1="20" x2="12.01" y2="20"></line></svg>';
      }

      row.appendChild(text);
      row.appendChild(trailing);
      row.addEventListener("click", function () {
        if (locked) {
          pendingSsid = ssid;
          wifiDialogTitle.textContent = ssid;
          wifiDialogSub.textContent = "Enter the password for this Wi-Fi network.";
          wifiDialogInput.value = "";
          wifiDialogError.textContent = "";
          wifiDialogError.classList.add("hidden");
          wifiDialogConnect.disabled = false;
          wifiDialogConnect.textContent = "Connect";
          wifiDialog.classList.add("open");
          setTimeout(function () { wifiDialogInput.focus(); }, 100);
        } else {
          connectOpenNetwork(ssid, row);
        }
      });

      if (isConnected) {
        state.wifi = ssid;
        state.wifiConnected = true;
      }
      wifiList.appendChild(row);
    });
    updateFooterControls();
  }

  async function connectOpenNetwork(ssid, rowEl) {
    var sub = rowEl ? rowEl.querySelector(".choice-sub") : null;
    if (sub) sub.textContent = "Connecting…";
    try {
      if (rf && rf.wifi && typeof rf.wifi.connect === "function") {
        await withTimeout(rf.wifi.connect(ssid, null), 10000);
      }
      markWifiConnected(ssid);
    } catch (err) {
      if (sub) sub.textContent = "Connection failed — " + (err.message || "retry");
    }
  }

  async function scanWifiNetworks() {
    wifiScanned = true;
    wifiRefreshBtn.classList.add("spinning");
    renderWifiEmpty("Scanning for networks…", "Searching available access points");

    if (!rf || !rf.wifi || typeof rf.wifi.scan !== "function") {
      wifiRefreshBtn.classList.remove("spinning");
      renderWifiEmpty(
        "No Wi-Fi networks found",
        "No Wi-Fi networks found — tap Skip Wi-Fi to continue offline"
      );
      return;
    }

    try {
      if (typeof rf.wifi.setEnabled === "function") {
        await withTimeout(rf.wifi.setEnabled(true), 3500).catch(function () {});
      }
      var nets = await withTimeout(rf.wifi.scan(), 8000);
      renderWifiList(nets);
    } catch (_err) {
      renderWifiEmpty(
        "No Wi-Fi networks found",
        "No Wi-Fi networks found — tap Skip Wi-Fi to continue offline"
      );
    } finally {
      wifiRefreshBtn.classList.remove("spinning");
    }
  }

  wifiRefreshBtn.addEventListener("click", function () {
    scanWifiNetworks();
  });

  wifiDialogCancel.addEventListener("click", function () {
    wifiDialog.classList.remove("open");
  });

  wifiDialogConnect.addEventListener("click", async function () {
    var psk = wifiDialogInput.value.trim();
    if (psk.length === 0) {
      wifiDialogError.textContent = "Please enter the network password.";
      wifiDialogError.classList.remove("hidden");
      wifiDialogInput.focus();
      return;
    }

    wifiDialogError.classList.add("hidden");
    wifiDialogConnect.disabled = true;
    wifiDialogConnect.textContent = "Connecting…";

    try {
      if (rf && rf.wifi && typeof rf.wifi.connect === "function") {
        var ok = await withTimeout(rf.wifi.connect(pendingSsid, psk), 12000);
        if (ok === false) {
          throw new Error("Could not connect. Check password and try again.");
        }
      }
      wifiDialog.classList.remove("open");
      markWifiConnected(pendingSsid);
    } catch (err) {
      wifiDialogError.textContent = err && err.message ? err.message : "Connection failed.";
      wifiDialogError.classList.remove("hidden");
    } finally {
      wifiDialogConnect.disabled = false;
      wifiDialogConnect.textContent = "Connect";
    }
  });

  /* ---- Step 3 & 4: Switches ---- */
  document.querySelectorAll("[role='switch']").forEach(function (row) {
    row.addEventListener("click", function () {
      var isSelected = row.classList.toggle("selected");
      row.setAttribute("aria-checked", String(isSelected));
      var setting = row.getAttribute("data-setting");
      if (setting) state[setting] = isSelected;
    });
  });

  /* ---- Step 3: Custom Select ---- */
  tzTrigger.addEventListener("click", function (e) {
    e.stopPropagation();
    var isOpen = tzMenu.classList.toggle("open");
    tzTrigger.setAttribute("aria-expanded", String(isOpen));
  });

  document.querySelectorAll("#tzMenu .select-option").forEach(function (opt) {
    opt.addEventListener("click", function () {
      document.querySelectorAll("#tzMenu .select-option").forEach(function (o) {
        o.classList.remove("selected");
      });
      opt.classList.add("selected");
      var val = opt.getAttribute("data-val") || "Europe / Moscow (UTC+3)";
      state.timezone = val;
      tzValue.textContent = val;
      tzMenu.classList.remove("open");
      tzTrigger.setAttribute("aria-expanded", "false");
    });
  });

  document.addEventListener("click", function () {
    tzMenu.classList.remove("open");
    tzTrigger.setAttribute("aria-expanded", "false");
  });

  /* ---- Step 5: Screen Lock ---- */
  document.querySelectorAll("#lockMethodList .choice-row").forEach(function (row) {
    row.addEventListener("click", function () {
      var method = row.getAttribute("data-method");
      if (method === "pin") {
        pinValue = "";
        renderPinDots();
        setLockSubview("pin");
      } else if (method === "pattern") {
        patternNodes = [];
        renderPattern();
        setLockSubview("pattern");
      } else if (method === "password") {
        lockPassInput.value = "";
        setLockSubview("password");
      }
    });
  });

  function renderPinDots() {
    pinDots.forEach(function (dot, idx) {
      dot.classList.toggle("filled", idx < pinValue.length);
    });
    updateFooterControls();
  }

  document.querySelectorAll("#pinKeypad .key-btn").forEach(function (btn) {
    btn.addEventListener("click", function () {
      var k = btn.getAttribute("data-key");
      if (k === "clear") {
        pinValue = "";
      } else if (k === "back") {
        pinValue = pinValue.slice(0, -1);
      } else if (pinValue.length < 6) {
        pinValue += k;
      }
      renderPinDots();
    });
  });

  function renderPattern() {
    document.querySelectorAll("#patternGrid .pattern-node").forEach(function (node) {
      node.classList.toggle("active", patternNodes.indexOf(node.getAttribute("data-node")) !== -1);
    });
    patternStatus.textContent = patternNodes.length === 1
      ? "1 node selected"
      : (patternNodes.length + " nodes selected");
    patternResetBtn.classList.toggle("hidden", patternNodes.length === 0);
    updateFooterControls();
  }

  document.querySelectorAll("#patternGrid .pattern-node").forEach(function (node) {
    node.addEventListener("click", function () {
      var id = node.getAttribute("data-node");
      if (id && patternNodes.indexOf(id) === -1) {
        patternNodes.push(id);
        renderPattern();
      }
    });
  });

  patternResetBtn.addEventListener("click", function () {
    patternNodes = [];
    renderPattern();
  });

  lockPassInput.addEventListener("input", function () {
    updateFooterControls();
  });

  /* ---- Step 6: Summary & Persist ---- */
  function updateSummary() {
    document.getElementById("sumLang").textContent = state.language;
    document.getElementById("sumWifi").textContent = state.wifi;
    document.getElementById("sumTz").textContent = state.timezone;
    document.getElementById("sumLock").textContent = state.lockType;
  }

  async function persistSettings() {
    if (!rf || !rf.settings || typeof rf.settings.set !== "function") return;
    var entries = [
      ["setup.completed", true],
      ["system.language", state.language],
      ["system.timezone", state.timezone],
      ["system.auto_time", Boolean(state.autoTime)],
      ["system.clock_24h", Boolean(state.clock24)],
      ["privacy.location", Boolean(state.location)],
      ["privacy.crash_logs", Boolean(state.crashLogs)],
      ["lock.type", state.lockType],
      ["lock.secret", state.lockSecret]
    ];
    for (var i = 0; i < entries.length; i++) {
      try {
        await withTimeout(rf.settings.set(entries[i][0], entries[i][1]), 1800);
      } catch (_err) {
        // Best-effort offline tolerance.
      }
    }
  }

  async function finishSetup() {
    savingSetup = true;
    btnNext.disabled = true;
    btnBack.classList.add("collapsed");
    setPrimaryLabel("Starting Redfin…");
    updateSummary();

    await persistSettings();

    if (window.parent && window.parent !== window) {
      window.parent.postMessage({ type: "redfin:ftu-complete", payload: state }, "*");
    }
    if (window.ipc && typeof window.ipc.postMessage === "function") {
      try {
        window.ipc.postMessage(JSON.stringify({ type: "FTU_COMPLETE", payload: state }));
      } catch (_err) {}
    }
    if (!window.parent || window.parent === window) {
      location.href = systemUrl();
    }
  }

  /* ---- Bottom Navigation ---- */
  btnSkip.addEventListener("click", function () {
    if (currentStep === 2) {
      state.wifi = "Offline setup";
      state.wifiConnected = false;
      currentStep += 1;
      updateUI();
    } else if (currentStep === 5) {
      state.lockType = "None (swipe)";
      state.lockSecret = "";
      currentStep += 1;
      updateUI();
    }
  });

  btnNext.addEventListener("click", function () {
    if (savingSetup) return;
    if (currentStep === 5 && lockMode !== "choose") {
      if (lockMode === "pin" && pinValue.length >= 4) {
        state.lockType = "PIN (" + pinValue.length + " digits)";
        state.lockSecret = pinValue;
      } else if (lockMode === "pattern" && patternNodes.length >= 4) {
        state.lockType = "Pattern";
        state.lockSecret = patternNodes.join("-");
      } else if (lockMode === "password" && lockPassInput.value.trim().length >= 4) {
        state.lockType = "Password";
        state.lockSecret = lockPassInput.value.trim();
      } else {
        return;
      }
      lockMode = "choose";
      currentStep += 1;
      updateUI();
      return;
    }

    if (currentStep < totalSteps - 1) {
      currentStep += 1;
      updateUI();
    } else {
      finishSetup();
    }
  });

  btnBack.addEventListener("click", function () {
    if (currentStep === 5 && lockMode !== "choose") {
      setLockSubview("choose");
      return;
    }
    if (currentStep > 0) {
      currentStep -= 1;
      updateUI();
    }
  });

  function init() {
    if (rf && rf.session && typeof rf.session.connect === "function") {
      try {
        rf.session.connect();
      } catch (_err) {}
    }
    loadDeviceInfo();
    updateUI();
  }

  init();
})();
