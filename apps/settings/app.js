(function () {
  "use strict";

  var rf = globalThis.redfin || null;

  var state = {
    connected: false,
    activeTab: "wifi",
    wifiStatus: null,
    wifiNetworks: [],
    pendingNetwork: null,
    brightMax: 100,
    audioStatus: null,
    modules: [],
    modFilter: "all",
    pendingPowerAction: null
  };

  var feedbackTimer = null;

  function $(id) {
    return document.getElementById(id);
  }

  function showFeedback(msg, kind) {
    var box = $("feedback");
    box.textContent = String(msg || "");
    box.className = "feedback" + (kind ? " " + kind : "");
    if (feedbackTimer) clearTimeout(feedbackTimer);
    feedbackTimer = setTimeout(function () {
      box.classList.add("hidden");
    }, 3400);
  }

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

  function setOnline(online) {
    state.connected = Boolean(online);
    var pill = $("conn-pill");
    pill.className = "conn-pill " + (state.connected ? "online" : "offline");
    $("conn-text").textContent = state.connected ? "Connected" : "Offline";
  }

  function applyAccent(hex, name) {
    if (!hex || !/^#[0-9a-fA-F]{3,8}$/.test(hex)) return;
    document.documentElement.style.setProperty("--accent", hex);
    var matchedName = name || "";
    document.querySelectorAll(".swatch").forEach(function (btn) {
      var isMatch = btn.getAttribute("data-accent").toLowerCase() === hex.toLowerCase();
      btn.classList.toggle("active", isMatch);
      if (isMatch && !matchedName) matchedName = btn.getAttribute("data-name") || "";
    });
    if (matchedName) $("accent-name").textContent = matchedName;
  }

  function switchTab(tabName) {
    state.activeTab = tabName;
    document.querySelectorAll(".tab").forEach(function (t) {
      t.classList.toggle("active", t.getAttribute("data-tab") === tabName);
    });
    document.querySelectorAll(".panel").forEach(function (p) {
      p.classList.toggle("active", p.id === "panel-" + tabName);
    });
    if (tabName === "modules") loadModules();
    if (tabName === "about") { loadHealth(); loadSettingsAll(); }
    if (tabName === "power") loadPower();
    if (tabName === "audio") loadAudio();
    if (tabName === "cellular") loadCellular();
    if (tabName === "wifi") loadWifiStatus();
  }

  function goBack() {
    if (window.parent && window.parent !== window) {
      window.parent.postMessage({ type: "redfin:back" }, "*");
    } else if (location.hostname.endsWith(".localhost")) {
      var port = location.port ? ":" + location.port : "";
      location.href = location.protocol + "//homescreen.localhost" + port + "/";
    } else {
      location.href = "/apps/homescreen/";
    }
  }

  /* ---- WI-FI ---- */
  function renderWifiStatus(st) {
    state.wifiStatus = st || null;
    if (!st) {
      $("wifi-state-sub").textContent = "Service unavailable";
      return;
    }
    $("wifi-toggle").checked = Boolean(st.enabled);
    $("wifi-state-sub").textContent = st.enabled ? ("State: " + (st.state || "enabled")) : "Radio disabled";
    $("wifi-ssid").textContent = st.ssid || "—";
    $("wifi-ip").textContent = st.ip_address || "—";
    $("wifi-iface").textContent = st.interface || "—";
    $("wifi-dbm").textContent = typeof st.signal_dbm === "number" ? st.signal_dbm + " dBm" : "—";
    $("wifi-disc-btn").disabled = !st.ssid;
  }

  function renderWifiNetworks(nets) {
    var list = $("wifi-list");
    list.innerHTML = "";
    var sorted = (Array.isArray(nets) ? nets.slice() : []).sort(function (a, b) {
      return Number(b.signal_dbm || -100) - Number(a.signal_dbm || -100);
    });
    state.wifiNetworks = sorted;
    $("wifi-net-count").textContent = String(sorted.length);
    if (sorted.length === 0) {
      var empty = document.createElement("div");
      empty.className = "empty";
      empty.textContent = "No networks found.";
      list.appendChild(empty);
      return;
    }
    sorted.forEach(function (net) {
      var item = document.createElement("button");
      item.type = "button";
      item.className = "net-item" + (net.connected ? " connected" : "");

      var left = document.createElement("div");
      var ssid = document.createElement("div");
      ssid.className = "net-ssid";
      ssid.textContent = net.ssid || "(hidden)";
      var meta = document.createElement("div");
      meta.className = "net-meta";
      var band = net.frequency_mhz >= 4900 ? "5 GHz" : "2.4 GHz";
      meta.textContent = (net.security || "Open") + " · " + band + " · " + net.signal_dbm + " dBm";
      left.appendChild(ssid);
      left.appendChild(meta);

      var right = document.createElement("div");
      right.className = "net-right";
      var sec = String(net.security || "").toLowerCase();
      if (sec && sec !== "open" && sec !== "none") {
        right.innerHTML = '<svg class="lock-svg" viewBox="0 0 24 24" aria-hidden="true"><rect x="5" y="11" width="14" height="9" rx="2" fill="none" stroke="currentColor" stroke-width="2"/><path d="M8.5 11V8a3.5 3.5 0 0 1 7 0v3" fill="none" stroke="currentColor" stroke-width="2"/></svg>';
      }
      if (net.connected) {
        var badge = document.createElement("span");
        badge.className = "badge ok";
        badge.textContent = "Connected";
        right.appendChild(badge);
      }

      item.appendChild(left);
      item.appendChild(right);
      item.addEventListener("click", function () {
        openConnectDrawer(net);
      });
      list.appendChild(item);
    });
  }

  function openConnectDrawer(net) {
    state.pendingNetwork = net;
    var drawer = $("wifi-connect-drawer");
    $("wifi-target-ssid").textContent = net.ssid || "(hidden)";
    var sec = String(net.security || "Open");
    $("wifi-target-sec").textContent = "Security: " + sec + " (" + net.signal_dbm + " dBm)";
    var isOpen = sec.toLowerCase() === "open" || sec.toLowerCase() === "none" || sec === "";
    $("wifi-psk-wrap").classList.toggle("hidden", isOpen);
    $("wifi-psk-input").value = "";
    drawer.classList.remove("hidden");
  }

  async function loadWifiStatus() {
    if (!rf || !rf.wifi) return;
    try {
      var st = await withTimeout(rf.wifi.getStatus(), 3000);
      renderWifiStatus(st);
      setOnline(true);
    } catch (_err) {
      $("wifi-state-sub").textContent = "Offline — Wi-Fi service unreachable";
    }
  }

  async function scanWifi() {
    if (!rf || !rf.wifi) {
      showFeedback("Wi-Fi SDK unavailable", "warn");
      return;
    }
    var btn = $("wifi-scan-btn");
    btn.disabled = true;
    btn.textContent = "Scanning…";
    try {
      var nets = await withTimeout(rf.wifi.scan(), 8000);
      renderWifiNetworks(nets);
      showFeedback("Found " + (Array.isArray(nets) ? nets.length : 0) + " networks", "ok");
      setOnline(true);
    } catch (err) {
      showFeedback("Scan failed: " + err.message, "danger");
    } finally {
      btn.disabled = false;
      btn.textContent = "Scan Networks";
    }
  }

  /* ---- CELLULAR ---- */
  function renderCellular(m) {
    if (!m) {
      $("cell-sub").textContent = "Modem service unavailable";
      return;
    }
    $("cell-toggle").checked = Boolean(m.enabled);
    $("cell-sub").textContent = m.enabled ? "Radio active" : "Radio off";
    var bars = Math.max(0, Math.min(4, Number(m.signal_bars || 0)));
    $("cell-bars").className = "big-bars bars-" + bars;
    $("cell-bars-text").textContent = bars + " / 4";
    $("cell-operator").textContent = m.operator_name || (m.enabled ? "Searching…" : "Radio Off");
    $("cell-reg").textContent = "Registration: " + (m.registration || "unknown");
    $("cell-sim").textContent = m.sim_state || "—";
    $("cell-type").textContent = m.network_type || "—";
    $("cell-driver").textContent = m.driver || "—";
    $("cell-imei").textContent = m.imei || "—";
  }

  async function loadCellular() {
    if (!rf || !rf.modem) return;
    try {
      var m = await withTimeout(rf.modem.getStatus(), 3000);
      renderCellular(m);
      setOnline(true);
    } catch (_err) {
      $("cell-sub").textContent = "Offline — modem service unreachable";
    }
  }

  /* ---- DISPLAY & POWER ---- */
  function renderBattery(b) {
    if (!b) return;
    var lvl = Math.max(0, Math.min(100, Math.round(b.level || 0)));
    $("batt-badge").textContent = lvl + "%" + (b.charging ? " ⚡" : "");
    $("batt-badge").className = "badge " + (b.charging ? "ok" : (lvl <= 15 ? "warn" : ""));
    $("batt-bar-fill").style.width = lvl + "%";
    $("batt-level").textContent = lvl + "%";
    $("batt-volt").textContent = (typeof b.voltage_mv === "number" ? b.voltage_mv + " mV" : "—");
    $("batt-temp").textContent = (typeof b.temp_c === "number" ? b.temp_c.toFixed(1) + " °C" : "—");
    $("batt-status").textContent = b.status || "—";
    $("batt-tech").textContent = b.technology || "—";
    $("batt-chg").textContent = b.charging ? "Yes" : "No";
  }

  async function loadPower() {
    if (!rf || !rf.power) return;
    try {
      var b = await withTimeout(rf.power.getBattery(), 3000);
      renderBattery(b);
      setOnline(true);
    } catch (_err) {}
    try {
      var br = await withTimeout(rf.power.getBrightness(), 3000);
      if (typeof br === "number") {
        if (br > 100) {
          state.brightMax = 255;
          $("bright-slider").max = "255";
        }
        $("bright-slider").value = String(br);
        $("bright-val").textContent = state.brightMax === 100 ? (br + "%") : (br + " / 255");
      }
    } catch (_err) {}
  }

  function askPowerConfirm(action) {
    state.pendingPowerAction = action;
    $("power-confirm-text").textContent = action === "reboot"
      ? "Reboot device now?"
      : "Power off device now?";
    $("power-confirm").classList.remove("hidden");
  }

  /* ---- AUDIO ---- */
  function renderAudio(a) {
    state.audioStatus = a || null;
    if (!a) return;
    var vol = Math.max(0, Math.min(100, Number(a.volume || 0)));
    $("audio-vol-slider").value = String(vol);
    $("audio-vol-val").textContent = vol + "%";
    $("audio-mute-toggle").checked = Boolean(a.muted);
    $("audio-headset").textContent = "Headset: " + (a.headset_connected ? "plugged" : "unplugged");
    $("audio-headset").className = "badge " + (a.headset_connected ? "ok" : "");
    document.querySelectorAll(".seg-btn").forEach(function (btn) {
      btn.classList.toggle("active", btn.getAttribute("data-route") === a.route);
    });
  }

  async function loadAudio() {
    if (!rf || !rf.audio) return;
    try {
      var a = await withTimeout(rf.audio.getStatus(), 3000);
      renderAudio(a);
      setOnline(true);
    } catch (_err) {}
  }

  /* ---- MODULES ---- */
  function makeTagGroup(label, items) {
    if (!Array.isArray(items) || items.length === 0) return null;
    var wrap = document.createElement("div");
    wrap.className = "tag-group";
    var l = document.createElement("div");
    l.className = "tag-label";
    l.textContent = label;
    var tags = document.createElement("div");
    tags.className = "tags";
    items.forEach(function (val) {
      var t = document.createElement("span");
      t.className = "tag";
      t.textContent = val;
      tags.appendChild(t);
    });
    wrap.appendChild(l);
    wrap.appendChild(tags);
    return wrap;
  }

  function renderModules() {
    var mods = state.modules || [];
    var total = mods.length;
    var running = mods.filter(function (m) { return m.running; }).length;
    var enabled = mods.filter(function (m) { return m.enabled; }).length;
    $("mod-total").textContent = String(total);
    $("mod-running").textContent = String(running);
    $("mod-enabled").textContent = String(enabled);
    $("mod-stopped").textContent = String(Math.max(0, total - running));

    var filtered = state.modFilter === "all"
      ? mods
      : mods.filter(function (m) { return String(m.kind || "").toLowerCase() === state.modFilter; });

    var host = $("mod-list");
    host.innerHTML = "";
    if (filtered.length === 0) {
      var empty = document.createElement("div");
      empty.className = "card empty";
      empty.textContent = total === 0
        ? "No modules reported (api-daemon offline or empty module registry)."
        : "No modules match the selected filter.";
      host.appendChild(empty);
      return;
    }

    filtered.forEach(function (m) {
      var card = document.createElement("div");
      card.className = "mod-card";

      var head = document.createElement("div");
      head.className = "mod-head";

      var left = document.createElement("div");
      var title = document.createElement("div");
      title.className = "mod-title";
      var dot = document.createElement("span");
      dot.className = "status-dot" + (m.running ? " run" : "");
      title.appendChild(dot);
      var nameSpan = document.createElement("span");
      nameSpan.textContent = m.name || m.id;
      title.appendChild(nameSpan);
      var kind = document.createElement("span");
      var k = String(m.kind || "extension").toLowerCase();
      kind.className = "kind-badge kind-" + k;
      kind.textContent = k;
      title.appendChild(kind);

      var sub = document.createElement("div");
      sub.className = "mod-id mono";
      sub.textContent = m.id + " · v" + (m.version || "0.1.0") + (m.running && m.pid ? (" · PID " + m.pid) : (m.running ? " · running" : " · stopped"));

      left.appendChild(title);
      left.appendChild(sub);

      var enBadge = document.createElement("span");
      enBadge.className = "badge " + (m.enabled ? "ok" : "warn");
      enBadge.textContent = m.enabled ? "Enabled" : "Disabled";

      head.appendChild(left);
      head.appendChild(enBadge);
      card.appendChild(head);

      var pGroup = makeTagGroup("Provides", m.provides);
      if (pGroup) card.appendChild(pGroup);
      var rGroup = makeTagGroup("Requires", m.requires);
      if (rGroup) card.appendChild(rGroup);
      var cGroup = makeTagGroup("Capabilities", m.capabilities);
      if (cGroup) card.appendChild(cGroup);

      var btns = document.createElement("div");
      btns.className = "btn-row";

      var toggleBtn = document.createElement("button");
      toggleBtn.type = "button";
      toggleBtn.className = "btn small";
      toggleBtn.textContent = m.enabled ? "Disable" : "Enable";
      toggleBtn.addEventListener("click", async function () {
        try {
          await withTimeout(rf.modules.setEnabled(m.id, !m.enabled), 4000);
          showFeedback(m.id + (m.enabled ? " disabled" : " enabled"), "ok");
          loadModules();
        } catch (err) {
          showFeedback("Failed: " + err.message, "danger");
        }
      });

      var restartBtn = document.createElement("button");
      restartBtn.type = "button";
      restartBtn.className = "btn small primary";
      restartBtn.textContent = "Restart";
      restartBtn.addEventListener("click", async function () {
        restartBtn.disabled = true;
        try {
          await withTimeout(rf.modules.restart(m.id), 5000);
          showFeedback("Restarted " + m.id, "ok");
          loadModules();
        } catch (err) {
          showFeedback("Restart failed: " + err.message, "danger");
        } finally {
          restartBtn.disabled = false;
        }
      });

      btns.appendChild(toggleBtn);
      btns.appendChild(restartBtn);
      card.appendChild(btns);
      host.appendChild(card);
    });
  }

  async function loadModules() {
    if (!rf || !rf.modules) return;
    try {
      var list = await withTimeout(rf.modules.list(), 3500);
      if (Array.isArray(list)) {
        state.modules = list;
        setOnline(true);
        renderModules();
      }
    } catch (_err) {
      renderModules();
    }
  }

  /* ---- ABOUT ---- */
  async function loadHealth() {
    var box = $("health-json");
    try {
      var res = await fetch("/api/health", { cache: "no-store" });
      if (!res.ok) {
        box.textContent = "HTTP " + res.status + " " + res.statusText;
        return;
      }
      var data = await res.json();
      box.textContent = JSON.stringify(data, null, 2);
      if (data.board || data.target) {
        $("subtitle").textContent = (data.board || data.target) + (data.arch ? " · " + data.arch : "");
      }
    } catch (_err) {
      box.textContent = "Offline — /api/health not reachable.";
    }
  }

  async function loadSettingsAll() {
    if (!rf || !rf.settings) return;
    try {
      var rows = await withTimeout(rf.settings.getAll(), 3000);
      var host = $("settings-kv-list");
      host.innerHTML = "";
      var arr = Array.isArray(rows) ? rows : [];
      $("kv-count").textContent = String(arr.length);
      if (arr.length === 0) {
        var empty = document.createElement("div");
        empty.className = "empty";
        empty.textContent = "No persisted keys yet.";
        host.appendChild(empty);
        return;
      }
      arr.forEach(function (entry) {
        var row = document.createElement("div");
        row.className = "kv-row";
        var k = document.createElement("span");
        k.className = "k";
        k.textContent = entry.key;
        var v = document.createElement("span");
        v.className = "v";
        v.textContent = typeof entry.value === "string" ? entry.value : JSON.stringify(entry.value);
        row.appendChild(k);
        row.appendChild(v);
        host.appendChild(row);
        if (entry.key === "theme.accent" && typeof entry.value === "string") {
          applyAccent(entry.value);
        }
      });
    } catch (_err) {}
  }

  function wireUi() {
    $("back-btn").addEventListener("click", goBack);
    document.querySelectorAll(".tab").forEach(function (btn) {
      btn.addEventListener("click", function () {
        switchTab(btn.getAttribute("data-tab"));
      });
    });

    // Wi-Fi
    $("wifi-toggle").addEventListener("change", async function (ev) {
      if (!rf || !rf.wifi) return;
      try {
        await withTimeout(rf.wifi.setEnabled(Boolean(ev.target.checked)), 4000);
        showFeedback("Wi-Fi " + (ev.target.checked ? "enabled" : "disabled"), "ok");
        loadWifiStatus();
      } catch (err) {
        ev.target.checked = !ev.target.checked;
        showFeedback("Wi-Fi toggle failed: " + err.message, "danger");
      }
    });
    $("wifi-scan-btn").addEventListener("click", scanWifi);
    $("wifi-disc-btn").addEventListener("click", async function () {
      if (!rf || !rf.wifi) return;
      try {
        await withTimeout(rf.wifi.disconnect(), 4000);
        showFeedback("Disconnected from Wi-Fi", "ok");
        loadWifiStatus();
      } catch (err) {
        showFeedback("Disconnect failed: " + err.message, "danger");
      }
    });
    $("wifi-psk-eye").addEventListener("click", function () {
      var inp = $("wifi-psk-input");
      var show = inp.type === "password";
      inp.type = show ? "text" : "password";
      $("wifi-psk-eye").textContent = show ? "Hide" : "Show";
    });
    $("wifi-connect-cancel").addEventListener("click", function () {
      state.pendingNetwork = null;
      $("wifi-connect-drawer").classList.add("hidden");
    });
    $("wifi-connect-confirm").addEventListener("click", async function () {
      if (!rf || !rf.wifi || !state.pendingNetwork) return;
      var net = state.pendingNetwork;
      var psk = $("wifi-psk-wrap").classList.contains("hidden")
        ? null
        : ($("wifi-psk-input").value || null);
      try {
        await withTimeout(rf.wifi.connect(net.ssid, psk), 8000);
        showFeedback("Connected to " + net.ssid, "ok");
        $("wifi-connect-drawer").classList.add("hidden");
        loadWifiStatus();
      } catch (err) {
        showFeedback("Connect failed: " + err.message, "danger");
      }
    });

    // Cellular
    $("cell-toggle").addEventListener("change", async function (ev) {
      if (!rf || !rf.modem) return;
      try {
        await withTimeout(rf.modem.setRadioEnabled(Boolean(ev.target.checked)), 4000);
        showFeedback("Cellular radio " + (ev.target.checked ? "enabled" : "disabled"), "ok");
        loadCellular();
      } catch (err) {
        ev.target.checked = !ev.target.checked;
        showFeedback("Radio toggle failed: " + err.message, "danger");
      }
    });
    $("cell-refresh-btn").addEventListener("click", loadCellular);

    // Power
    var brightTimer = null;
    $("bright-slider").addEventListener("input", function (ev) {
      var val = Number(ev.target.value);
      $("bright-val").textContent = state.brightMax === 100 ? (val + "%") : (val + " / 255");
      if (brightTimer) clearTimeout(brightTimer);
      brightTimer = setTimeout(function () {
        if (rf && rf.power) {
          withTimeout(rf.power.setBrightness(val), 2500).catch(function () {});
        }
      }, 80);
    });
    document.querySelectorAll(".led-btn").forEach(function (btn) {
      btn.addEventListener("click", async function () {
        if (!rf || !rf.power) return;
        var color = btn.getAttribute("data-led");
        try {
          if (color === "off") {
            await withTimeout(rf.power.setLed("red", 0), 2500);
            await withTimeout(rf.power.setLed("green", 0), 2500);
            await withTimeout(rf.power.setLed("blue", 0), 2500);
            showFeedback("LEDs turned off", "ok");
          } else {
            await withTimeout(rf.power.setLed(color, 255), 2500);
            showFeedback("LED set to " + color, "ok");
          }
        } catch (err) {
          showFeedback("LED error: " + err.message, "danger");
        }
      });
    });
    $("vibrate-btn").addEventListener("click", async function () {
      if (!rf || !rf.power) return;
      try {
        await withTimeout(rf.power.vibrate(150), 2500);
        showFeedback("Vibrated 150ms", "ok");
      } catch (err) {
        showFeedback("Vibrate failed: " + err.message, "danger");
      }
    });
    $("reboot-btn").addEventListener("click", function () { askPowerConfirm("reboot"); });
    $("poweroff-btn").addEventListener("click", function () { askPowerConfirm("poweroff"); });
    $("power-confirm-no").addEventListener("click", function () {
      state.pendingPowerAction = null;
      $("power-confirm").classList.add("hidden");
    });
    $("power-confirm-yes").addEventListener("click", async function () {
      var act = state.pendingPowerAction;
      $("power-confirm").classList.add("hidden");
      state.pendingPowerAction = null;
      if (!rf || !rf.power || !act) return;
      try {
        if (act === "reboot") {
          await withTimeout(rf.power.reboot(), 4000);
          showFeedback("Reboot requested", "warn");
        } else {
          await withTimeout(rf.power.poweroff(), 4000);
          showFeedback("Power off requested", "warn");
        }
      } catch (err) {
        showFeedback("Action denied: " + err.message, "danger");
      }
    });

    // Audio
    var volTimer = null;
    $("audio-vol-slider").addEventListener("input", function (ev) {
      var val = Number(ev.target.value);
      $("audio-vol-val").textContent = val + "%";
      if (volTimer) clearTimeout(volTimer);
      volTimer = setTimeout(function () {
        if (rf && rf.audio) {
          withTimeout(rf.audio.setVolume(val), 2500).catch(function () {});
        }
      }, 80);
    });
    $("audio-mute-toggle").addEventListener("change", async function (ev) {
      if (!rf || !rf.audio) return;
      try {
        await withTimeout(rf.audio.setMuted(Boolean(ev.target.checked)), 2500);
        showFeedback(ev.target.checked ? "Audio muted" : "Audio unmuted", "ok");
      } catch (err) {
        showFeedback("Mute failed: " + err.message, "danger");
      }
    });
    document.querySelectorAll(".seg-btn").forEach(function (btn) {
      btn.addEventListener("click", async function () {
        if (!rf || !rf.audio) return;
        var route = btn.getAttribute("data-route");
        try {
          await withTimeout(rf.audio.setRoute(route), 2500);
          document.querySelectorAll(".seg-btn").forEach(function (b) {
            b.classList.toggle("active", b === btn);
          });
          showFeedback("Audio route: " + route, "ok");
        } catch (err) {
          showFeedback("Route failed: " + err.message, "danger");
        }
      });
    });
    $("audio-tone-btn").addEventListener("click", async function () {
      if (!rf || !rf.audio) return;
      try {
        await withTimeout(rf.audio.playTone(440, 400), 3000);
        showFeedback("Playing 440 Hz test tone", "ok");
      } catch (err) {
        showFeedback("Test tone failed: " + err.message, "danger");
      }
    });

    // Modules
    $("mod-refresh-btn").addEventListener("click", loadModules);
    document.querySelectorAll("#mod-filters .chip").forEach(function (chip) {
      chip.addEventListener("click", function () {
        state.modFilter = chip.getAttribute("data-kind") || "all";
        document.querySelectorAll("#mod-filters .chip").forEach(function (c) {
          c.classList.toggle("active", c === chip);
        });
        renderModules();
      });
    });

    // About / Theme / Setup Wizard
    $("health-refresh-btn").addEventListener("click", loadHealth);
    var runSetupBtn = $("run-setup-btn");
    if (runSetupBtn) {
      runSetupBtn.addEventListener("click", async function () {
        if (rf && rf.settings && typeof rf.settings.set === "function") {
          try {
            await withTimeout(rf.settings.set("setup.completed", false), 2500);
          } catch (_err) {}
        }
        if (window.parent && window.parent !== window) {
          window.parent.postMessage({ type: "redfin:launch", appId: "setup" }, "*");
        } else if (location.hostname.endsWith(".localhost")) {
          var port = location.port ? ":" + location.port : "";
          location.href = location.protocol + "//setup.localhost" + port + "/";
        } else {
          location.href = "/apps/setup/";
        }
      });
    }
    document.querySelectorAll(".swatch").forEach(function (btn) {
      btn.addEventListener("click", async function () {
        var hex = btn.getAttribute("data-accent");
        var name = btn.getAttribute("data-name");
        applyAccent(hex, name);
        if (window.parent && window.parent !== window) {
          window.parent.postMessage({ type: "redfin:theme", accent: hex }, "*");
        }
        if (rf && rf.settings) {
          try {
            await withTimeout(rf.settings.set("theme.accent", hex), 3000);
            showFeedback("Theme saved: " + name, "ok");
            loadSettingsAll();
          } catch (err) {
            showFeedback("Applied locally (" + err.message + ")", "warn");
          }
        }
      });
    });

    window.addEventListener("message", function (ev) {
      if (ev && ev.data && ev.data.type === "redfin:theme" && ev.data.accent) {
        applyAccent(ev.data.accent);
      }
    });
  }

  function wireSdkEvents() {
    if (!rf || typeof rf.on !== "function") return;
    rf.on("__open", function () {
      setOnline(true);
      loadWifiStatus();
      loadCellular();
      loadPower();
      loadAudio();
      loadModules();
      loadSettingsAll();
    });
    rf.on("__close", function () { setOnline(false); });
    rf.on("__error", function () { setOnline(false); });

    if (rf.wifi && typeof rf.wifi.on === "function") {
      rf.wifi.on("status_changed", renderWifiStatus);
      rf.wifi.on("scan_results", renderWifiNetworks);
    }
    if (rf.modem && typeof rf.modem.on === "function") {
      rf.modem.on("status_changed", renderCellular);
    }
    if (rf.power && typeof rf.power.on === "function") {
      rf.power.on("battery_changed", renderBattery);
      rf.power.on("brightness_changed", function (lvl) {
        if (typeof lvl === "number") {
          $("bright-slider").value = String(lvl);
          $("bright-val").textContent = state.brightMax === 100 ? (lvl + "%") : (lvl + " / 255");
        }
      });
    }
    if (rf.audio && typeof rf.audio.on === "function") {
      rf.audio.on("status_changed", renderAudio);
      rf.audio.on("headset_changed", function (connected) {
        $("audio-headset").textContent = "Headset: " + (connected ? "plugged" : "unplugged");
        $("audio-headset").className = "badge " + (connected ? "ok" : "");
      });
    }
    if (rf.modules && typeof rf.modules.on === "function") {
      rf.modules.on("state_changed", loadModules);
    }
    if (rf.settings && typeof rf.settings.on === "function") {
      rf.settings.on("changed", function (payload) {
        if (payload && payload.key === "theme.accent" && typeof payload.value === "string") {
          applyAccent(payload.value);
        }
      });
    }
    try {
      if (rf.session && typeof rf.session.connect === "function") {
        rf.session.connect();
      }
    } catch (_err) {}
  }

  function init() {
    wireUi();
    wireSdkEvents();
    loadHealth();
    loadWifiStatus();
    loadCellular();
    loadPower();
    loadAudio();
    loadModules();
    loadSettingsAll();
  }

  init();
})();
