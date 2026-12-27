(function () {
  "use strict";

  var rf = globalThis.redfin || null;

  var state = {
    activeCall: null,
    callStartMs: null,
    timerInterval: null,
    muted: false,
    speaker: false,
    messages: []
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
    }, 3200);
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

  function formatDuration(sec) {
    var s = Math.max(0, Math.floor(sec || 0));
    var mm = String(Math.floor(s / 60)).padStart(2, "0");
    var ss = String(s % 60).padStart(2, "0");
    return mm + ":" + ss;
  }

  function renderModemStatus(m) {
    if (!m) {
      $("st-operator").textContent = "Modem Offline";
      $("st-sim").textContent = "SIM —";
      $("st-driver").textContent = "offline";
      $("sig-bars").className = "sig-bars bars-0";
      return;
    }
    var bars = m.enabled ? Math.max(0, Math.min(4, Number(m.signal_bars || 0))) : 0;
    $("sig-bars").className = "sig-bars bars-" + bars;
    $("st-operator").textContent = m.enabled
      ? (m.operator_name || m.registration || "Ready")
      : "Radio Off";
    $("st-sim").textContent = "SIM " + (m.sim_state || "—");
    $("st-driver").textContent = m.driver || "modem";
  }

  function stopTimer() {
    if (state.timerInterval) {
      clearInterval(state.timerInterval);
      state.timerInterval = null;
    }
  }

  function updateCallTimer() {
    if (!state.activeCall) return;
    var base = Number(state.activeCall.duration_sec || 0);
    if (state.callStartMs) {
      var elapsed = Math.floor((Date.now() - state.callStartMs) / 1000);
      $("call-timer").textContent = formatDuration(Math.max(base, elapsed));
    } else {
      $("call-timer").textContent = formatDuration(base);
    }
  }

  function renderActiveCall(call) {
    var st = call ? String(call.state || "").toLowerCase() : "";
    var ended = !call || st === "ended" || st === "disconnected" || st === "idle";
    if (ended) {
      state.activeCall = null;
      state.callStartMs = null;
      stopTimer();
      $("active-call").classList.add("hidden");
      $("dial-btn").classList.remove("hangup");
      $("dial-btn").querySelector("span").textContent = "Call";
      return;
    }

    var isNew = !state.activeCall || state.activeCall.id !== call.id;
    state.activeCall = call;
    $("active-call").classList.remove("hidden");
    $("call-state").textContent = call.state || "active";
    $("call-number").textContent = call.number || "Unknown";
    var incoming = String(call.direction || "").toLowerCase() === "incoming" && st === "ringing";
    $("call-answer-btn").classList.toggle("hidden", !incoming);
    $("dial-btn").classList.add("hangup");
    $("dial-btn").querySelector("span").textContent = "Hang Up";

    if (st === "active" && (isNew || !state.callStartMs)) {
      state.callStartMs = Date.now() - Number(call.duration_sec || 0) * 1000;
      stopTimer();
      state.timerInterval = setInterval(updateCallTimer, 1000);
    }
    updateCallTimer();
  }

  function renderSmsList(list) {
    var arr = (Array.isArray(list) ? list.slice() : []).sort(function (a, b) {
      return Number(b.timestamp || 0) - Number(a.timestamp || 0);
    });
    state.messages = arr;
    $("sms-count").textContent = String(arr.length);
    var unread = arr.filter(function (m) { return !m.read; }).length;
    var badge = $("sms-unread");
    badge.textContent = String(unread);
    badge.classList.toggle("hidden", unread === 0);

    var host = $("sms-list");
    host.innerHTML = "";
    if (arr.length === 0) {
      var empty = document.createElement("div");
      empty.className = "empty";
      empty.textContent = "No messages yet.";
      host.appendChild(empty);
      return;
    }
    arr.forEach(function (msg) {
      var item = document.createElement("div");
      item.className = "sms-item";
      var head = document.createElement("div");
      head.className = "sms-head";
      var sender = document.createElement("span");
      sender.className = "sms-sender";
      if (!msg.read) {
        var dot = document.createElement("span");
        dot.className = "unread-dot";
        sender.appendChild(dot);
      }
      var sText = document.createElement("span");
      sText.textContent = msg.sender || "Unknown";
      sender.appendChild(sText);

      var time = document.createElement("span");
      time.className = "sms-time";
      var ts = Number(msg.timestamp || 0);
      if (ts > 0) {
        var d = new Date(ts > 1e12 ? ts : ts * 1000);
        time.textContent = d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
      } else {
        time.textContent = "";
      }

      head.appendChild(sender);
      head.appendChild(time);

      var body = document.createElement("div");
      body.className = "sms-body";
      body.textContent = msg.body || "";

      item.appendChild(head);
      item.appendChild(body);
      host.appendChild(item);
    });
  }

  async function refreshModem() {
    if (!rf || !rf.modem) return;
    try {
      var st = await withTimeout(rf.modem.getStatus(), 3000);
      renderModemStatus(st);
    } catch (_err) {
      renderModemStatus(null);
    }
    try {
      var calls = await withTimeout(rf.modem.listCalls(), 3000);
      if (Array.isArray(calls) && calls.length > 0) {
        var active = calls.find(function (c) {
          var s = String(c.state || "").toLowerCase();
          return s !== "ended" && s !== "disconnected" && s !== "idle";
        });
        renderActiveCall(active || null);
      } else {
        renderActiveCall(null);
      }
    } catch (_err) {}
  }

  async function refreshSms() {
    if (!rf || !rf.modem) return;
    try {
      var list = await withTimeout(rf.modem.listSms(), 3000);
      renderSmsList(list);
    } catch (_err) {}
  }

  async function handleDialOrHangup() {
    if (!rf || !rf.modem) {
      showFeedback("Modem SDK unavailable", "warn");
      return;
    }
    if (state.activeCall) {
      try {
        await withTimeout(rf.modem.hangup(state.activeCall.id), 4000);
        renderActiveCall(null);
        showFeedback("Call ended", "");
      } catch (err) {
        showFeedback("Hang up failed: " + err.message, "danger");
      }
      return;
    }
    var num = String($("number-input").value || "").trim();
    if (!num) {
      showFeedback("Enter a phone number first", "warn");
      return;
    }
    try {
      var call = await withTimeout(rf.modem.dial(num), 5000);
      renderActiveCall(call || { id: "pending", number: num, direction: "outgoing", state: "dialing", duration_sec: 0 });
      showFeedback("Dialing " + num, "");
    } catch (err) {
      showFeedback("Dial failed: " + err.message, "danger");
    }
  }

  function switchTab(tab) {
    document.querySelectorAll(".mode-tab").forEach(function (t) {
      t.classList.toggle("active", t.getAttribute("data-tab") === tab);
    });
    $("panel-keypad").classList.toggle("active", tab === "keypad");
    $("panel-sms").classList.toggle("active", tab === "sms");
    if (tab === "sms") refreshSms();
  }

  function wireUi() {
    document.querySelectorAll(".mode-tab").forEach(function (btn) {
      btn.addEventListener("click", function () {
        switchTab(btn.getAttribute("data-tab"));
      });
    });

    // Keypad digits (with long-press 0 -> +)
    document.querySelectorAll(".key").forEach(function (btn) {
      var pressTimer = null;
      var longFired = false;
      var key = btn.getAttribute("data-key") || "";
      var longVal = btn.getAttribute("data-long");

      btn.addEventListener("pointerdown", function () {
        longFired = false;
        if (longVal) {
          pressTimer = setTimeout(function () {
            longFired = true;
            $("number-input").value += longVal;
          }, 480);
        }
      });
      btn.addEventListener("pointerup", function () {
        if (pressTimer) {
          clearTimeout(pressTimer);
          pressTimer = null;
        }
        if (!longFired) {
          $("number-input").value += key;
        }
      });
      btn.addEventListener("pointercancel", function () {
        if (pressTimer) {
          clearTimeout(pressTimer);
          pressTimer = null;
        }
      });
    });

    var bsTimer = null;
    $("backspace-btn").addEventListener("pointerdown", function () {
      bsTimer = setTimeout(function () {
        $("number-input").value = "";
      }, 600);
    });
    $("backspace-btn").addEventListener("pointerup", function () {
      if (bsTimer) {
        clearTimeout(bsTimer);
        bsTimer = null;
      }
      var cur = $("number-input").value;
      if (cur.length > 0) $("number-input").value = cur.slice(0, -1);
    });
    $("backspace-btn").addEventListener("pointercancel", function () {
      if (bsTimer) {
        clearTimeout(bsTimer);
        bsTimer = null;
      }
    });

    $("dial-btn").addEventListener("click", handleDialOrHangup);
    $("call-hangup-btn").addEventListener("click", handleDialOrHangup);
    $("call-answer-btn").addEventListener("click", async function () {
      if (!rf || !rf.modem || !state.activeCall) return;
      try {
        await withTimeout(rf.modem.answer(state.activeCall.id), 4000);
        refreshModem();
      } catch (err) {
        showFeedback("Answer failed: " + err.message, "danger");
      }
    });
    $("call-mute-btn").addEventListener("click", async function () {
      state.muted = !state.muted;
      $("call-mute-btn").classList.toggle("active", state.muted);
      if (rf && rf.audio) {
        withTimeout(rf.audio.setMuted(state.muted), 2500).catch(function () {});
      }
    });
    $("call-speaker-btn").addEventListener("click", async function () {
      state.speaker = !state.speaker;
      $("call-speaker-btn").classList.toggle("active", state.speaker);
      if (rf && rf.audio) {
        withTimeout(rf.audio.setRoute(state.speaker ? "speaker" : "earpiece"), 2500).catch(function () {});
      }
    });

    // SMS
    $("sms-form").addEventListener("submit", async function (ev) {
      ev.preventDefault();
      if (!rf || !rf.modem) {
        showFeedback("Modem SDK unavailable", "warn");
        return;
      }
      var to = String($("sms-to").value || "").trim();
      var body = String($("sms-body").value || "").trim();
      if (!to || !body) return;
      var sendBtn = $("sms-send-btn");
      sendBtn.disabled = true;
      try {
        await withTimeout(rf.modem.sendSms(to, body), 5000);
        $("sms-body").value = "";
        showFeedback("SMS sent to " + to, "");
        refreshSms();
      } catch (err) {
        showFeedback("SMS failed: " + err.message, "danger");
      } finally {
        sendBtn.disabled = false;
      }
    });
    $("sms-refresh-btn").addEventListener("click", refreshSms);

    window.addEventListener("message", function (ev) {
      if (ev && ev.data && ev.data.type === "redfin:theme" && ev.data.accent) {
        if (/^#[0-9a-fA-F]{3,8}$/.test(ev.data.accent)) {
          document.documentElement.style.setProperty("--accent", ev.data.accent);
        }
      }
    });
  }

  function wireSdkEvents() {
    if (!rf || typeof rf.on !== "function") return;
    rf.on("__open", function () {
      refreshModem();
      refreshSms();
    });
    if (rf.modem && typeof rf.modem.on === "function") {
      rf.modem.on("status_changed", renderModemStatus);
      rf.modem.on("call_state_changed", renderActiveCall);
      rf.modem.on("sms_received", function (msg) {
        if (msg) {
          state.messages.unshift(msg);
          renderSmsList(state.messages);
          showFeedback("SMS from " + (msg.sender || "unknown"), "");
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
    refreshModem();
    refreshSms();
    setInterval(refreshModem, 12000);
  }

  init();
})();
