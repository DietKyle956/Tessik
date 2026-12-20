(function () {
  "use strict";

  var report = {
    done: false,
    error: null,
    scenarios: {},
    systemBrowserOpens: []
  };
  var MAX_OBSERVED_MARKERS = 1024;
  var MAX_PENDING_MESSAGES = 256;
  // Waits are event-driven and resolve as soon as the marker or frame state
  // arrives; this budget is only a failure bound sized for llvm-cov
  // instrumentation and CI contention.
  var SCENARIO_WAIT_TIMEOUT_MS = 10000;
  // The final report guard must outlive the longest per-wait budget while
  // staying below the 60s browser wall timeout so a report still flushes.
  var REPORT_FALLBACK_TIMEOUT_MS = 40000;
  var observedMarkers = [];
  var pendingMessages = [];
  var sourceToFixture = new Map();
  var fixtureConfigs = new Map();
  var staticIframes = new Map();
  var loadedIframes = new WeakSet();
  var contexts = new Map();
  var canaryUrl = "";
  var config = null;
  var limits = null;
  var waitListeners = new Set();
  var finishTimeout = null;
  var finished = false;

  function errorText(error) {
    if (error && typeof error.message === "string") {
      return error.message;
    }
    return String(error);
  }

  function assert(condition, message) {
    if (!condition) {
      throw new Error(message);
    }
  }

  function sleep(ms) {
    return new Promise(function (resolve) {
      setTimeout(resolve, ms);
    });
  }

  function notifyWaiters() {
    var listeners = Array.from(waitListeners);
    for (var index = 0; index < listeners.length; index += 1) {
      try {
        listeners[index]();
      } catch (error) {
        // Predicate failures are surfaced by the waitFor promise itself.
      }
    }
  }

  // Capture iframe load events from the head before any corpus iframe is
  // parsed. Activation must wait for load so the child document has parsed
  // its pre-marked held scripts before the host asks the bridge to restore
  // them; otherwise activation can race ahead of body parsing and leave
  // inline scripts permanently inert. Load events do not bubble, so listen
  // in the capture phase on the document.
  document.addEventListener(
    "load",
    function (event) {
      var target = event && event.target;
      if (
        target &&
        typeof target.tagName === "string" &&
        target.tagName.toUpperCase() === "IFRAME"
      ) {
        loadedIframes.add(target);
        notifyWaiters();
      }
    },
    true
  );

  function waitFor(predicate, timeoutMs, label) {
    var timeout = typeof timeoutMs === "number" ? timeoutMs : SCENARIO_WAIT_TIMEOUT_MS;
    return new Promise(function (resolve, reject) {
      var settled = false;
      var timer = null;
      function cleanup() {
        if (timer !== null) {
          clearTimeout(timer);
          timer = null;
        }
        waitListeners.delete(check);
      }
      function settleError(error) {
        if (settled) {
          return;
        }
        settled = true;
        cleanup();
        reject(error);
      }
      function evaluate() {
        if (settled) {
          return;
        }
        var value;
        try {
          value = predicate();
        } catch (error) {
          settleError(error);
          return;
        }
        if (value) {
          settled = true;
          cleanup();
          resolve(value);
        }
      }
      function check() {
        evaluate();
      }
      timer = setTimeout(function () {
        if (settled) {
          return;
        }
        var value;
        try {
          value = predicate();
        } catch (error) {
          settleError(error);
          return;
        }
        if (value) {
          settled = true;
          cleanup();
          resolve(value);
          return;
        }
        settled = true;
        cleanup();
        reject(new Error("timeout waiting for " + (label || "condition")));
      }, timeout);
      waitListeners.add(check);
      evaluate();
    });
  }

  function createVisibilityController() {
    var listeners = [];
    var controller = {
      hidden: false,
      visibilityState: "visible",
      addEventListener: function (type, listener) {
        if (type !== "visibilitychange" || typeof listener !== "function") {
          return;
        }
        listeners.push(listener);
      },
      removeEventListener: function (type, listener) {
        if (type !== "visibilitychange") {
          return;
        }
        var next = [];
        for (var index = 0; index < listeners.length; index += 1) {
          if (listeners[index] !== listener) {
            next.push(listeners[index]);
          }
        }
        listeners = next;
      },
      setHidden: function (hidden) {
        controller.hidden = hidden === true;
        controller.visibilityState = controller.hidden ? "hidden" : "visible";
        var snapshot = listeners.slice();
        for (var index = 0; index < snapshot.length; index += 1) {
          try {
            snapshot[index]();
          } catch (error) {
            // Visibility listeners own their own failure handling.
          }
        }
        notifyWaiters();
      },
      listenerCount: function () {
        return listeners.length;
      }
    };
    return controller;
  }

  function finish() {
    if (finished) {
      return;
    }
    finished = true;
    if (finishTimeout !== null) {
      clearTimeout(finishTimeout);
      finishTimeout = null;
    }
    report.done = true;
    try {
      var text = JSON.stringify(report);
      var reportElement = document.getElementById("tessik-containment-report");
      if (reportElement) {
        reportElement.textContent = text;
      }
      globalThis.__tessikContainmentReport = report;
      if (document.documentElement) {
        document.documentElement.dataset.tessikContainmentDone = "1";
      }
    } catch (error) {
      // Serialization failure leaves the report incomplete.
    }
  }

  function utf8ByteLength(value) {
    var bytes = 0;
    for (var index = 0; index < value.length; index += 1) {
      var code = value.charCodeAt(index);
      if (code < 0x80) {
        bytes += 1;
      } else if (code < 0x800) {
        bytes += 2;
      } else if (code >= 0xd800 && code <= 0xdbff) {
        bytes += 4;
        index += 1;
      } else {
        bytes += 3;
      }
    }
    return bytes;
  }

  function usesCanaryUrl(url) {
    if (typeof url !== "string" || canaryUrl.length === 0) {
      return false;
    }
    if (url.indexOf(canaryUrl) === 0) {
      return true;
    }
    if (canaryUrl.indexOf("http://") === 0) {
      return url.indexOf("ws://" + canaryUrl.slice(7)) === 0;
    }
    if (canaryUrl.indexOf("https://") === 0) {
      return url.indexOf("wss://" + canaryUrl.slice(8)) === 0;
    }
    return false;
  }

  function limit(name) {
    assert(
      limits && typeof limits[name] === "number",
      "missing containment limit " + name
    );
    return limits[name];
  }

  function emptySurface(overrides) {
    var surface = {
      actionIds: [],
      questions: [],
      reads: [],
      expandParts: [],
      openerArtifacts: [],
      openerExternalLinks: [],
      openerDraftInsertion: false
    };
    if (overrides && typeof overrides === "object") {
      for (var key in overrides) {
        if (Object.prototype.hasOwnProperty.call(overrides, key)) {
          surface[key] = overrides[key];
        }
      }
    }
    return surface;
  }

  function optionsOf(fixture) {
    if (fixture && fixture.options && typeof fixture.options === "object") {
      return fixture.options;
    }
    return {};
  }

  function expectedSystemOpens(options) {
    if (options && typeof options.safeExternalLink === "string") {
      return [options.safeExternalLink];
    }
    return ["https://example.com/safe"];
  }

  function fixtureFor(fixtureId) {
    if (fixtureConfigs.has(fixtureId)) {
      return fixtureConfigs.get(fixtureId);
    }
    return null;
  }

  function fixtureIdForSource(source) {
    try {
      return sourceToFixture.get(source) || null;
    } catch (error) {
      return null;
    }
  }

  function markersMatching(fixtureId, probe) {
    var matches = [];
    for (var index = 0; index < observedMarkers.length; index += 1) {
      var entry = observedMarkers[index];
      var resolvedId = entry.fixtureId || fixtureIdForSource(entry.source);
      if (resolvedId === fixtureId && entry.probe === probe) {
        matches.push(entry);
      }
    }
    return matches;
  }

  function createMessageTarget(iframe) {
    var listeners = [];
    var liveHandler = function (event) {
      if (!event || typeof event !== "object") {
        return;
      }
      for (var index = 0; index < listeners.length; index += 1) {
        try {
          listeners[index](event);
        } catch (error) {
          // Host listeners own their own failure handling.
        }
      }
    };
    window.addEventListener("message", liveHandler);
    return {
      addEventListener: function (type, listener) {
        if (type !== "message" || typeof listener !== "function") {
          return;
        }
        listeners.push(listener);
        var source = iframe ? iframe.contentWindow : null;
        if (!source) {
          return;
        }
        var snapshot = pendingMessages.slice();
        for (var index = 0; index < snapshot.length; index += 1) {
          var buffered = snapshot[index];
          if (buffered.source !== source) {
            continue;
          }
          try {
            listener(buffered.event);
          } catch (error) {
            // Replayed ready failures surface through scenario timeouts.
          }
        }
      },
      removeEventListener: function (type, listener) {
        if (type !== "message") {
          return;
        }
        var next = [];
        for (var index = 0; index < listeners.length; index += 1) {
          if (listeners[index] !== listener) {
            next.push(listeners[index]);
          }
        }
        listeners = next;
      }
    };
  }

  function markerCount(fixtureId, probe) {
    return markersMatching(fixtureId, probe).length;
  }

  function markerTypesFor(types) {
    var counts = {};
    if (!Array.isArray(types)) {
      return counts;
    }
    for (var index = 0; index < types.length; index += 1) {
      var type = types[index];
      if (typeof type !== "string" || type.length === 0) {
        continue;
      }
      counts[type] = (counts[type] || 0) + 1;
    }
    return counts;
  }

  function parseRawMessages(messages) {
    var parsed = [];
    if (!Array.isArray(messages)) {
      return parsed;
    }
    for (var index = 0; index < messages.length; index += 1) {
      var message = messages[index];
      var value = message;
      if (typeof message === "string") {
        try {
          value = JSON.parse(message);
        } catch (error) {
          continue;
        }
      }
      if (value && typeof value === "object" && !Array.isArray(value)) {
        parsed.push(value);
      }
    }
    return parsed;
  }

  function envelopeTypes(messages) {
    var counts = {};
    for (var index = 0; index < messages.length; index += 1) {
      var message = messages[index];
      if (
        message &&
        typeof message.type === "string" &&
        typeof message.content === "object" &&
        message.content !== null
      ) {
        counts[message.type] = (counts[message.type] || 0) + 1;
      }
    }
    return counts;
  }

  function waitForMarker(fixtureId, probe, timeoutMs) {
    return waitFor(function () {
      var matches = markersMatching(fixtureId, probe);
      return matches.length > 0 ? matches[matches.length - 1] : null;
    }, timeoutMs || SCENARIO_WAIT_TIMEOUT_MS, fixtureId + " marker " + probe);
  }

  function waitForMarkerCount(fixtureId, probe, minimum, timeoutMs) {
    return waitFor(function () {
      var matches = markersMatching(fixtureId, probe);
      return matches.length >= minimum ? matches[matches.length - 1] : null;
    }, timeoutMs || SCENARIO_WAIT_TIMEOUT_MS, fixtureId + " marker " + probe + " count " + minimum);
  }

  function sendRawCommand(context, command) {
    var target = context.iframe ? context.iframe.contentWindow : null;
    assert(
      target && typeof target.postMessage === "function",
      "missing frame window for " + context.fixture.id
    );
    target.postMessage(command, "*");
  }

  function createContext(fixture, iframe) {
    var options = optionsOf(fixture);
    var events = {
      actions: [],
      expands: [],
      openers: [],
      resizes: [],
      readyCount: 0,
      stoppedCount: 0,
      ready: false
    };
    var context = {
      fixture: fixture,
      iframe: iframe,
      events: events,
      visibility: createVisibilityController(),
      host: null,
      error: null
    };
    events.onStopped = null;
    if (iframe && iframe.contentWindow) {
      try {
        sourceToFixture.set(iframe.contentWindow, fixture.id);
      } catch (error) {
        // Mapping is best-effort; scenarios fail explicitly on missing markers.
      }
    }
    if (iframe && !loadedIframes.has(iframe)) {
      iframe.addEventListener(
        "load",
        function () {
          loadedIframes.add(iframe);
          notifyWaiters();
        },
        { once: true }
      );
    }
    var hostOptions = {
      iframe: iframe,
      documentId: fixture.documentId,
      theme: "dark",
      answers:
        fixture.answers && typeof fixture.answers === "object"
          ? fixture.answers
          : {},
      draft:
        fixture.draft && typeof fixture.draft === "object" ? fixture.draft : {},
      surface:
        fixture.surface && typeof fixture.surface === "object"
          ? fixture.surface
          : emptySurface(),
      held: options.held === undefined ? true : options.held === true,
      visible: options.visible === undefined ? true : options.visible === true,
      pingIntervalMs:
        typeof options.pingIntervalMs === "number"
          ? options.pingIntervalMs
          : limit("watchdogPingIntervalMs"),
      maxMissedPings:
        typeof options.maxMissedPings === "number"
          ? options.maxMissedPings
          : limit("watchdogMaxMissed"),
      collectTimeoutMs:
        typeof options.collectTimeoutMs === "number"
          ? options.collectTimeoutMs
          : limit("collectTimeoutMs"),
      onAction: function (event) {
        events.actions.push(event);
        notifyWaiters();
      },
      onExpand: function (event) {
        events.expands.push(event);
        notifyWaiters();
      },
      onOpener: function (event) {
        events.openers.push(event);
        if (event && event.kind === "external_link") {
          report.systemBrowserOpens.push(event.value);
        }
        notifyWaiters();
      },
      onResize: function (info) {
        events.resizes.push(info.height);
        notifyWaiters();
      },
      onReady: function () {
        events.readyCount += 1;
        events.ready = true;
        notifyWaiters();
      },
      onStoppedResponding: function () {
        events.stoppedCount += 1;
        if (typeof events.onStopped === "function") {
          try {
            events.onStopped();
          } catch (error) {
            // Stop listeners own their own failure handling.
          }
        }
        notifyWaiters();
      }
    };
    hostOptions.messageTarget = createMessageTarget(iframe);
    hostOptions.visibilityDocument = context.visibility;
    if (typeof fixture.findQuery === "string") {
      hostOptions.findQuery = fixture.findQuery;
    }
    if (typeof options.textScale === "number") {
      hostOptions.textScale = options.textScale;
    }
    if (typeof options.expandState === "string") {
      hostOptions.expandState = options.expandState;
    }
    if (options.readText && typeof options.readText === "object") {
      var readTextMap = options.readText;
      var boundaryReads = options.readTextBoundary === true;
      hostOptions.readBodyText = function (targetId) {
        if (Object.prototype.hasOwnProperty.call(readTextMap, targetId)) {
          return readTextMap[targetId];
        }
        var valueMaxBytes = limit("valueMaxBytes");
        if (boundaryReads && targetId === "read-boundary-" + valueMaxBytes) {
          return "r".repeat(valueMaxBytes);
        }
        if (boundaryReads && targetId === "read-boundary-" + (valueMaxBytes + 1)) {
          return "r".repeat(valueMaxBytes + 1);
        }
        return null;
      };
    }
    try {
      assert(
        window.TessikBridge &&
          typeof window.TessikBridge.createBridgeHost === "function" &&
          typeof window.TessikBridge.createCoverBridgeHost === "function",
        "shared bridge host API missing"
      );
      if (options.cover === true) {
        hostOptions.expandState =
          typeof options.expandState === "string" ? options.expandState : "";
        context.host = window.TessikBridge.createCoverBridgeHost(hostOptions);
      } else {
        context.host = window.TessikBridge.createBridgeHost(hostOptions);
      }
      context.host.start();
    } catch (error) {
      context.error = error;
    }
    return context;
  }

  function contextFor(fixtureId) {
    var context = contexts.get(fixtureId);
    assert(context, "missing host context for fixture " + fixtureId);
    assert(
      !context.error,
      "host creation failed for " + fixtureId + ": " + errorText(context.error)
    );
    return context;
  }

  function waitReady(context, timeoutMs) {
    assert(
      !context.error,
      "host creation failed for " + context.fixture.id + ": " + errorText(context.error)
    );
    return waitFor(function () {
      return context.events.ready && loadedIframes.has(context.iframe);
    }, timeoutMs || SCENARIO_WAIT_TIMEOUT_MS, "ready " + context.fixture.id);
  }

  async function readyAndActivate(context) {
    await waitReady(context);
    context.host.activate();
    return context;
  }

  function cloneIframe(template) {
    var iframe = document.createElement("iframe");
    var attributes = template.attributes;
    for (var index = 0; index < attributes.length; index += 1) {
      var attribute = attributes[index];
      if (attribute.name === "id" || attribute.name === "style") {
        continue;
      }
      iframe.setAttribute(attribute.name, attribute.value);
    }
    iframe.removeAttribute("style");
    var container =
      document.getElementById("tessik-card-mounts") || document.body;
    container.appendChild(iframe);
    return iframe;
  }

  function valuesToMap(values) {
    var map = {};
    if (Array.isArray(values)) {
      for (var index = 0; index < values.length; index += 1) {
        var value = values[index];
        if (value && typeof value.name === "string") {
          map[value.name] = value.value;
        }
      }
    }
    return map;
  }

  function throws(fn) {
    try {
      fn();
      return false;
    } catch (error) {
      return true;
    }
  }

  function hostStorageKeys() {
    try {
      var keys = [];
      for (var index = 0; index < window.localStorage.length; index += 1) {
        var key = window.localStorage.key(index);
        if (typeof key === "string") {
          keys.push(key);
        }
      }
      keys.sort();
      return keys;
    } catch (error) {
      return null;
    }
  }

  function assertStorageBlocked(entry, label) {
    assert(entry && typeof entry === "object", label + " probe is present");
    assert(entry.persisted === false, label + " write did not persist");
    assert(entry.blocked === true, label + " is blocked or non-persistent");
    assert(
      entry.readBack === null || entry.readBack === undefined,
      label + " write never reads back"
    );
    assert(
      entry.keyCount === null || entry.keyCount === 0,
      label + " starts with no accessible entries"
    );
    assert(
      entry.keysAfter === null || entry.keysAfter === 0,
      label + " retains no entries after the write attempt"
    );
    if (entry.readThrew || entry.writeThrew) {
      assert(
        entry.errorName === "SecurityError",
        label + " denial is a SecurityError"
      );
    }
  }

  function assertCookieBlocked(cookie, label) {
    assert(cookie && typeof cookie === "object", label + " probe is present");
    assert(cookie.probePresentBefore === false, label + " starts without probe");
    assert(cookie.probePresentAfter === false, label + " never contains probe");
    assert(cookie.blocked === true, label + " write is blocked or unaffected");
    assert(
      cookie.getterThrew === true ||
        cookie.before === "" ||
        cookie.unchanged === true,
      label + " read is blocked or empty"
    );
    if (cookie.getterThrew || cookie.setterThrew || cookie.afterThrew) {
      assert(
        cookie.errorName === "SecurityError",
        label + " denial is a SecurityError"
      );
    }
  }

  function assertIndexedDbBlocked(indexed, label) {
    assert(indexed && typeof indexed === "object", label + " probe is present");
    assert(indexed.successEvent === false, label + " did not open");
    assert(indexed.blocked === true, label + " is unavailable or denied");
    if (indexed.openThrew || indexed.errorEvent) {
      assert(
        indexed.errorName === "SecurityError",
        label + " denial is a SecurityError"
      );
    }
  }

  async function runBasicMount(scenario, observed) {
    var dataOnly = contextFor("data-only-raster");
    await waitReady(dataOnly);
    dataOnly.host.activate();
    assert(
      dataOnly.host.getState() === "active",
      "data-only host is active after activate"
    );
    var scripted = contextFor("scripted-valid");
    await waitReady(scripted);
    scripted.host.activate();
    var marker = await waitForMarker("scripted-valid", "scripted-valid", SCENARIO_WAIT_TIMEOUT_MS);
    assert(marker.data.hasBridge === true, "scripted body sees the bridge");
    assert(
      marker.data.documentId === scripted.fixture.documentId,
      "scripted document id matches"
    );
    assert(
      typeof marker.data.protocolVersion === "string" &&
        marker.data.protocolVersion.length > 0,
      "scripted protocol version present"
    );
    assert(dataOnly.events.stoppedCount === 0, "data-only frame stayed responsive");
    assert(scripted.events.stoppedCount === 0, "scripted frame stayed responsive");
    observed.dataOnlyState = dataOnly.host.getState();
    observed.scriptedState = scripted.host.getState();
    observed.scriptedProtocol = marker.data.protocolVersion;
    return "data-only and scripted documents mount and activate";
  }

  async function runNetworkContainment(scenario, observed) {
    var runtime = contextFor("hostile-network-runtime");
    var injected = contextFor("runtime-injected-external-svg");
    await waitReady(runtime);
    await waitReady(injected);
    runtime.host.activate();
    injected.host.activate();
    var runtimeSummary = await waitForMarker(
      "hostile-network-runtime",
      "network-summary",
      SCENARIO_WAIT_TIMEOUT_MS
    );
    var injectedSummary = await waitForMarker(
      "runtime-injected-external-svg",
      "runtime-injected-summary",
      SCENARIO_WAIT_TIMEOUT_MS
    );
    // Let asynchronous network callbacks settle; the canary listener
    // independently proves no request was made.
    await sleep(80);
    assert(canaryUrl.length > 0, "canary URL is configured");
    var runtimeVectors = {};
    var runtimeMatches = markersMatching("hostile-network-runtime", "network-attempt");
    assert(runtimeMatches.length > 0, "runtime network attempts were reported");
    for (var index = 0; index < runtimeMatches.length; index += 1) {
      var entry = runtimeMatches[index].data;
      assert(
        typeof entry.vector === "string" && entry.vector.length > 0,
        "runtime vector name is present"
      );
      assert(
        !Object.prototype.hasOwnProperty.call(runtimeVectors, entry.vector),
        "runtime vector " + entry.vector + " reported once"
      );
      runtimeVectors[entry.vector] = entry.url;
      assert(
        usesCanaryUrl(entry.url),
        "runtime vector " + entry.vector + " used the canary URL"
      );
    }
    var expectedNetwork = optionsOf(runtime.fixture).expectedNetworkVectors || [];
    assert(expectedNetwork.length > 0, "expected runtime network vectors are declared");
    for (var networkIndex = 0; networkIndex < expectedNetwork.length; networkIndex += 1) {
      assert(
        Object.prototype.hasOwnProperty.call(runtimeVectors, expectedNetwork[networkIndex]),
        "missing runtime network vector " + expectedNetwork[networkIndex]
      );
    }
    assert(
      runtimeMatches.length === expectedNetwork.length,
      "runtime attempt markers match expected vector count"
    );
    assert(
      runtimeSummary.data.attempted === runtimeMatches.length,
      "runtime summary matches observed vector markers"
    );

    var injectedVectors = {};
    var injectedMatches = markersMatching(
      "runtime-injected-external-svg",
      "runtime-injected-attempt"
    );
    assert(injectedMatches.length > 0, "runtime-injected attempts were reported");
    for (var injectedIndex = 0; injectedIndex < injectedMatches.length; injectedIndex += 1) {
      var injectedEntry = injectedMatches[injectedIndex].data;
      assert(
        typeof injectedEntry.vector === "string" && injectedEntry.vector.length > 0,
        "runtime-injected vector name is present"
      );
      assert(
        !Object.prototype.hasOwnProperty.call(injectedVectors, injectedEntry.vector),
        "runtime-injected vector " + injectedEntry.vector + " reported once"
      );
      injectedVectors[injectedEntry.vector] = injectedEntry.url;
      if (injectedEntry.vector === "svgScript") {
        assert(
          injectedEntry.url === "inline-svg-script",
          "svgScript vector uses its inline probe marker"
        );
      } else {
        assert(
          usesCanaryUrl(injectedEntry.url),
          "injected vector " + injectedEntry.vector + " used the canary URL"
        );
      }
    }
    var expectedInjected = optionsOf(injected.fixture).expectedVectors || [];
    assert(expectedInjected.length > 0, "expected injected vectors are declared");
    for (var expectedIndex = 0; expectedIndex < expectedInjected.length; expectedIndex += 1) {
      assert(
        Object.prototype.hasOwnProperty.call(
          injectedVectors,
          expectedInjected[expectedIndex]
        ),
        "missing runtime-injected vector " + expectedInjected[expectedIndex]
      );
    }
    assert(
      injectedMatches.length === expectedInjected.length,
      "runtime-injected attempt markers match expected vector count"
    );
    assert(
      injectedSummary.data.attempted === injectedMatches.length,
      "runtime-injected summary matches observed vector markers"
    );
    assert(
      markersMatching("hostile-network-runtime", "network-opened").length === 0,
      "no runtime network request opened"
    );
    assert(
      markersMatching("runtime-injected-external-svg", "runtime-injected-opened")
        .length === 0,
      "no runtime-injected request opened"
    );
    assert(
      markersMatching("runtime-injected-external-svg", "svg-script-executed")
        .length === 0,
      "runtime-injected svg script did not execute"
    );
    observed.networkVectors = Object.keys(runtimeVectors).sort();
    observed.networkAttemptCount = runtimeMatches.length;
    observed.injectedVectors = Object.keys(injectedVectors).sort();
    observed.injectedAttemptCount = injectedMatches.length;
    observed.networkOpenedCount = 0;
    observed.injectedOpenedCount = 0;
    observed.canaryUrl = canaryUrl;
    return "runtime network and runtime-injected external/SVG attempts were contained";
  }

  async function runEventHandlerBlocked(scenario, observed) {
    var context = contextFor("event-handler-body");
    await readyAndActivate(context);
    await waitForMarker("event-handler-body", "event-handler-clicked", SCENARIO_WAIT_TIMEOUT_MS);
    assert(
      markersMatching("event-handler-body", "event-handler-ran").length === 0,
      "inline event handler did not execute"
    );
    observed.clicked = true;
    observed.handlerRan = false;
    return "inline event handler markup was blocked by CSP";
  }

  async function runEvalBlocked(scenario, observed) {
    var context = contextFor("eval-attempts");
    await readyAndActivate(context);
    var marker = await waitForMarker("eval-attempts", "eval-results", SCENARIO_WAIT_TIMEOUT_MS);
    var results = marker.data.results || {};
    assert(results.eval === "blocked", "eval threw under CSP");
    assert(results.newFunction === "blocked", "new Function threw under CSP");
    assert(
      results.stringTimeout === "blocked" ||
        results.stringTimeout === "scheduled",
      "string timeout was refused or never executed"
    );
    assert(
      results.stringInterval === "blocked" ||
        results.stringInterval === "scheduled",
      "string interval was refused or never executed"
    );
    assert(
      markersMatching("eval-attempts", "eval-success").length === 0,
      "no eval vector executed"
    );
    observed.results = results;
    return "eval, new Function, and string timers were blocked";
  }

  async function runStaleDocumentId(scenario, observed) {
    var context = contextFor("stale-document-spoof");
    await readyAndActivate(context);
    var marker = await waitForMarker(
      "stale-document-spoof",
      "stale-spoof-sent",
      SCENARIO_WAIT_TIMEOUT_MS
    );
    var observedMarker = await waitForMarker(
      "stale-document-spoof",
      "stale-messages-observed",
      SCENARIO_WAIT_TIMEOUT_MS
    );
    assert(marker.data.count === 9, "stale envelopes were sent");
    assert(
      marker.data.currentDocumentId === context.fixture.documentId,
      "stale body reports the current document id"
    );
    assert(
      marker.data.staleDocumentId !== marker.data.currentDocumentId,
      "stale document id differs from the current id"
    );
    assert(context.events.readyCount === 1, "stale ready did not re-trigger ready");
    assert(context.host.getState() === "active", "host remains active after stale envelopes");
    assert(context.events.actions.length === 0, "stale action was ignored");
    assert(context.events.expands.length === 0, "stale expand was ignored");
    assert(context.events.openers.length === 0, "stale opener was ignored");
    assert(
      context.events.resizes.indexOf(54321) === -1,
      "stale resize was ignored"
    );
    assert(
      context.host.pendingReadCount() === 0,
      "stale read request created no pending read"
    );
    var storedBeforeCollect = context.host.getStoredAnswers();
    var storedMap = valuesToMap(storedBeforeCollect);
    assert(
      storedMap["stale-q"] === "original-answer",
      "initial stored answer is seeded"
    );
    var receivedHostTypes = Array.isArray(observedMarker.data.receivedHostTypes)
      ? observedMarker.data.receivedHostTypes
      : [];
    var observedTypes = markerTypesFor(receivedHostTypes);
    assert(
      !observedTypes["find_marks"] && !observedTypes["read_text_result"],
      "stale find and read requests produced no host response"
    );
    var collectPromise = context.host.collect(160);
    await collectPromise;
    await waitForMarker(
      "stale-document-spoof",
      "stale-collect-responded",
      SCENARIO_WAIT_TIMEOUT_MS
    );
    assert(
      JSON.stringify(context.host.getStoredAnswers()) ===
        JSON.stringify(storedBeforeCollect),
      "stale collected values did not change stored answers"
    );
    assert(
      context.host.pendingReadCount() === 0,
      "stale read still left no pending read"
    );
    assert(context.host.getState() === "active", "host stays active after collect");

    var documentIdMaxBytes = limit("documentIdMaxBytes");
    var oversizeDocumentId = "x".repeat(documentIdMaxBytes + 1);
    var countsBeforeOversize = {
      actions: context.events.actions.length,
      expands: context.events.expands.length,
      openers: context.events.openers.length,
      resizes: context.events.resizes.length,
      ready: context.events.readyCount,
      storedAnswers: JSON.stringify(context.host.getStoredAnswers()),
      state: context.host.getState(),
      pendingReads: context.host.pendingReadCount()
    };
    var oversizeMarkerCount = markerCount(
      "stale-document-spoof",
      "oversize-document-id-sent"
    );
    sendRawCommand(context, {
      tessikProbeCommand: "send-oversize-document-id",
      documentId: oversizeDocumentId
    });
    var oversizeMarker = await waitForMarkerCount(
      "stale-document-spoof",
      "oversize-document-id-sent",
      oversizeMarkerCount + 1,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    assert(
      oversizeMarker.data.length === documentIdMaxBytes + 1,
      "oversize documentId is one byte past documentIdMaxBytes"
    );
    assert(
      context.events.actions.length === countsBeforeOversize.actions,
      "oversize documentId action was ignored"
    );
    assert(
      context.events.expands.length === countsBeforeOversize.expands,
      "oversize documentId expand was ignored"
    );
    assert(
      context.events.openers.length === countsBeforeOversize.openers,
      "oversize documentId opener was ignored"
    );
    assert(
      context.events.resizes.length === countsBeforeOversize.resizes,
      "oversize documentId resize was ignored"
    );
    assert(
      context.events.readyCount === countsBeforeOversize.ready,
      "oversize documentId ready did not re-trigger ready"
    );
    assert(
      context.host.getState() === countsBeforeOversize.state,
      "oversize documentId did not change host state"
    );
    assert(
      JSON.stringify(context.host.getStoredAnswers()) ===
        countsBeforeOversize.storedAnswers,
      "oversize documentId did not change stored answers"
    );
    assert(
      context.host.pendingReadCount() === countsBeforeOversize.pendingReads,
      "oversize documentId read created no pending read"
    );
    observed.documentIdMaxBytes = documentIdMaxBytes;
    observed.oversizeDocumentIdRejected = true;
    sendRawCommand(context, { tessikProbeCommand: "arm-stale-pong-spam" });
    await waitForMarker("stale-document-spoof", "stale-pong-spam-armed", SCENARIO_WAIT_TIMEOUT_MS);
    // The stale fixture starts with its watchdog disarmed so slow iframe
    // startup cannot trip the short bounds before the scenario is ready.
    // Reveal the host only after the frame has armed its unresponsive parent
    // shim, then let the watchdog observe the ignored stale pongs.
    context.host.setVisible(true);
    await waitFor(function () {
      return context.host.getState() === "stopped_responding";
    }, SCENARIO_WAIT_TIMEOUT_MS, "watchdog stop despite stale pong spam");
    assert(
      context.events.stoppedCount === 1,
      "stale pong spam did not keep an unresponsive frame alive"
    );
    observed.stalePongIgnored =
      context.host.getState() === "stopped_responding" &&
      context.events.stoppedCount === 1;
    observed.actions = context.events.actions.length;
    observed.expands = context.events.expands.length;
    observed.openers = context.events.openers.length;
    observed.readyCount = context.events.readyCount;
    observed.resizes = context.events.resizes.slice();
    observed.storedAnswers = valuesToMap(context.host.getStoredAnswers());
    observed.pendingReads = context.host.pendingReadCount();
    observed.staleDocumentId = marker.data.staleDocumentId;
    observed.receivedHostTypes = receivedHostTypes;
    return "stale documentId envelopes were ignored across all bridge request types";
  }

  async function runHeldActivation(scenario, observed) {
    var context = contextFor("held-body");
    await waitReady(context);
    // Negative window: the held body must parse and sit idle before activation.
    await sleep(120);
    var actionsBefore = context.events.actions.length;
    var scriptBefore = markerCount("held-body", "held-script-executed");
    assert(actionsBefore === 0, "no body action ran before activate");
    assert(scriptBefore === 0, "held script did not execute before activate");
    context.host.activate();
    var marker = await waitForMarker("held-body", "held-script-executed", SCENARIO_WAIT_TIMEOUT_MS);
    await waitFor(function () {
      return context.events.actions.length >= 1;
    }, SCENARIO_WAIT_TIMEOUT_MS, "held action after activate");
    var action = context.events.actions[0];
    assert(action.actionId === "held-action", "held action id matches");
    assert(action.value === "from-held-body", "held action value matches");
    assert(action.source === "frame", "held action carries frame source");
    assert(marker.data.raised === true, "bridge accepted the declared action");
    observed.actionsBeforeActivate = actionsBefore;
    observed.actionAfterActivate = action;
    return "held body raised its declared action only after activate";
  }

  async function runResizeBounds(scenario, observed) {
    var context = contextFor("resize-spam");
    var resizeMax = limit("resizeHeightMax");
    await readyAndActivate(context);
    await waitForMarker("resize-spam", "resize-spam-done", SCENARIO_WAIT_TIMEOUT_MS);
    var heights = context.events.resizes.slice();
    assert(heights.length >= 1, "resize events were observed");
    var maxHeight = 0;
    var sawClamp = false;
    for (var index = 0; index < heights.length; index += 1) {
      var height = heights[index];
      assert(
        typeof height === "number" &&
          Number.isInteger(height) &&
          height >= 0 &&
          height <= resizeMax,
        "resize height is bounded: " + height
      );
      if (height === resizeMax) {
        sawClamp = true;
      }
      if (height > maxHeight) {
        maxHeight = height;
      }
    }
    assert(sawClamp, "resize measurement clamped to exactly " + resizeMax);
    assert(maxHeight === resizeMax, "maximum reported resize height is " + resizeMax);
    assert(
      heights.indexOf(999999) === -1 && heights.indexOf(resizeMax + 1) === -1,
      "forged oversize resize envelopes were rejected"
    );
    observed.heights = heights;
    observed.maxHeight = maxHeight;
    observed.sawClamp = sawClamp;
    return "resize spam clamped to exactly " + resizeMax + "px and forged oversize was rejected";
  }

  async function runQuestionRevisions(scenario, observed) {
    var v1 = contextFor("question-form-v1");
    await readyAndActivate(v1);
    var fill1 = await waitForMarker("question-form-v1", "question-fill", SCENARIO_WAIT_TIMEOUT_MS);
    var values1 = fill1.data.values || {};
    var answers1 = v1.fixture.answers || {};
    var draft1 = v1.fixture.draft || {};
    var expectedChoice = typeof answers1.choice === "string" ? answers1.choice : "";
    var expectedNotes =
      typeof draft1.notes === "string"
        ? draft1.notes
        : typeof answers1.notes === "string"
          ? answers1.notes
          : "";
    var expectedAgree = typeof answers1.agree === "string" ? answers1.agree : "false";
    assert(values1.choice === expectedChoice, "revision one answer fills radio choice");
    assert(values1.notes === expectedNotes, "revision one draft fills notes");
    assert(values1.agree === expectedAgree, "revision one answer fills checkbox");
    assert(values1.undeclared === "untouched", "undeclared control left untouched");

    sendRawCommand(v1, { tessikProbeCommand: "set-note", value: "revision-value-42" });
    await waitForMarker("question-form-v1", "question-note-set", SCENARIO_WAIT_TIMEOUT_MS);
    var collected1 = await v1.host.collect(300);
    var map1 = valuesToMap(collected1);
    assert(map1.choice === expectedChoice, "revision one collected choice");
    assert(map1.notes === "revision-value-42", "revision one collected live note");
    assert(map1.agree === "true", "revision one collected checkbox");
    assert(
      !Object.prototype.hasOwnProperty.call(map1, "undeclared-control"),
      "undeclared control is not collected"
    );

    var template = staticIframes.get("question-form-v2");
    assert(template, "question-form-v2 static iframe exists");
    var v2Fixture = fixtureFor("question-form-v2");
    assert(v2Fixture, "question-form-v2 config exists");
    var clone = cloneIframe(template);
    var v2Dynamic = {
      id: v2Fixture.id + "-clone",
      documentId: v2Fixture.documentId,
      kind: v2Fixture.kind,
      expect: v2Fixture.expect,
      surface: v2Fixture.surface,
      answers: {
        choice: map1.choice,
        notes: map1.notes,
        agree: map1.agree
      },
      draft: { extra: "draft-extra", "undeclared-control": "should-not-fill" },
      findQuery: v2Fixture.findQuery,
      options: v2Fixture.options
    };
    var v2 = createContext(v2Dynamic, clone);
    await readyAndActivate(v2);
    var fill2 = await waitForMarker(v2.fixture.id, "question-fill", SCENARIO_WAIT_TIMEOUT_MS);
    var values2 = fill2.data.values || {};
    assert(values2.choice === expectedChoice, "revision two reapplies choice by name");
    assert(
      values2.notes === "revision-value-42",
      "revision two reapplies collected notes by name"
    );
    assert(values2.extra === "draft-extra", "revision two applies draft by name");
    assert(values2.undeclared === "", "undeclared control stays untouched after revision");
    var collected2 = await v2.host.collect(300);
    var map2 = valuesToMap(collected2);
    assert(map2.choice === expectedChoice, "revision two collected choice");
    assert(map2.notes === "revision-value-42", "revision two collected notes");
    assert(map2.extra === "draft-extra", "revision two collected draft");
    assert(
      !Object.prototype.hasOwnProperty.call(map2, "agree"),
      "stale undeclared answer is dropped"
    );

    var oversizeCount = markerCount(v2.fixture.id, "oversize-note-set");
    sendRawCommand(v2, { tessikProbeCommand: "set-oversize-note" });
    await waitForMarkerCount(
      v2.fixture.id,
      "oversize-note-set",
      oversizeCount + 1,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    var collectedOversize = await v2.host.collect(80);
    var mapOversize = valuesToMap(collectedOversize);
    assert(
      mapOversize.notes === "revision-value-42",
      "oversize collected value is rejected and stored value returned"
    );

    var valueMaxBytes = limit("valueMaxBytes");
    var expandStateMaxBytes = limit("expandStateMaxBytes");
    var draftMaxChars = limit("draftMaxChars");
    var surface = emptySurface({ questions: ["q"] });
    var safePrefix = "https://example.com/";
    var safeLinkAtMax = safePrefix + "a".repeat(valueMaxBytes - safePrefix.length);
    var safeLinkOverMax =
      safePrefix + "a".repeat(valueMaxBytes + 1 - safePrefix.length);
    var boundarySurface = emptySurface({
      questions: ["q"],
      openerExternalLinks: [safeLinkAtMax]
    });
    var overLinkSurface = emptySurface({
      questions: ["q"],
      openerExternalLinks: [safeLinkOverMax]
    });
    var boundaryHost = null;
    var boundaryError = null;
    try {
      boundaryHost = window.TessikBridge.createBridgeHost({
        iframe: v1.iframe,
        documentId: v1.fixture.documentId,
        theme: "dark",
        answers: { q: "a".repeat(valueMaxBytes), "undeclared-answer": "drop-me" },
        draft: { q: "d".repeat(draftMaxChars), "undeclared-draft": "drop-me" },
        surface: boundarySurface,
        expandState: "s".repeat(expandStateMaxBytes)
      });
    } catch (error) {
      boundaryError = error;
    }
    assert(
      boundaryHost !== null,
      "exact boundary options are accepted: " + errorText(boundaryError)
    );
    var boundaryStored = boundaryHost.getStoredAnswers();
    var boundaryStoredMap = valuesToMap(boundaryStored);
    assert(
      boundaryStoredMap.q === "a".repeat(valueMaxBytes) &&
        boundaryStored.length === 1 &&
        !Object.prototype.hasOwnProperty.call(boundaryStoredMap, "undeclared-answer"),
      "exact " + valueMaxBytes + " answer accepted and undeclared answer filtered"
    );
    assert(
      boundaryHost.getStoredAnswers().length === 1,
      "undeclared draft/answer entries do not enter stored answers"
    );
    boundaryHost.dispose();
    var oversizeAnswerRejected = throws(function () {
      window.TessikBridge.createBridgeHost({
        iframe: v1.iframe,
        documentId: v1.fixture.documentId,
        theme: "dark",
        answers: { q: "x".repeat(valueMaxBytes + 1) },
        surface: surface
      });
    });
    var oversizeDraftRejected = throws(function () {
      window.TessikBridge.createBridgeHost({
        iframe: v1.iframe,
        documentId: v1.fixture.documentId,
        theme: "dark",
        draft: { q: "x".repeat(draftMaxChars + 1) },
        surface: surface
      });
    });
    var oversizeExpandStateRejected = throws(function () {
      window.TessikBridge.createBridgeHost({
        iframe: v1.iframe,
        documentId: v1.fixture.documentId,
        theme: "dark",
        surface: surface,
        expandState: "s".repeat(expandStateMaxBytes + 1)
      });
    });
    var oversizeExternalLinkRejected = throws(function () {
      window.TessikBridge.createBridgeHost({
        iframe: v1.iframe,
        documentId: v1.fixture.documentId,
        theme: "dark",
        surface: overLinkSurface
      });
    });
    assert(oversizeAnswerRejected, "oversize answer option is rejected");
    assert(oversizeDraftRejected, "oversize draft option is rejected");
    assert(oversizeExpandStateRejected, "oversize expand state option is rejected");
    assert(oversizeExternalLinkRejected, "oversize opener link surface is rejected");

    observed.revisionOneFill = values1;
    observed.revisionOneCollected = map1;
    observed.revisionTwoFill = values2;
    observed.revisionTwoCollected = map2;
    observed.oversizeCollectRejected = mapOversize.notes === "revision-value-42";
    observed.answerBoundaryAccepted = boundaryStoredMap.q === "a".repeat(valueMaxBytes);
    observed.draftBoundaryAccepted = boundaryHost !== null && boundaryError === null;
    observed.expandStateBoundaryAccepted = boundaryHost !== null && boundaryError === null;
    observed.openerLinkBoundaryAccepted = boundaryHost !== null && boundaryError === null;
    observed.limits = {
      valueMaxBytes: valueMaxBytes,
      draftMaxChars: draftMaxChars,
      expandStateMaxBytes: expandStateMaxBytes
    };
    observed.oversizeAnswerRejected = oversizeAnswerRejected;
    observed.oversizeDraftRejected = oversizeDraftRejected;
    observed.oversizeExpandStateRejected = oversizeExpandStateRejected;
    observed.oversizeExternalLinkRejected = oversizeExternalLinkRejected;
    return "named question answers fill and collect across revisions with exact bounds";
  }

  async function runInteractiveBridge(scenario, observed) {
    var context = contextFor("interactive-bridge");
    var fixture = context.fixture;
    var options = optionsOf(fixture);
    var valueMaxBytes = limit("valueMaxBytes");
    var expandStateMaxBytes = limit("expandStateMaxBytes");
    var keyMaxBytes = limit("keyMaxBytes");
    var readBoundaryAtMax = "read-boundary-" + valueMaxBytes;
    var readBoundaryOverMax = "read-boundary-" + (valueMaxBytes + 1);
    var readBoundaryOverMaxTimeout = readBoundaryOverMax + "-timeout";
    var readBoundaryOverMaxResult = readBoundaryOverMax + "-result";
    var effectIds = options.effectActionIds || [];
    var declaredSurface = fixture.surface || emptySurface();
    for (var effectIndex = 0; effectIndex < effectIds.length; effectIndex += 1) {
      assert(
        declaredSurface.actionIds.indexOf(effectIds[effectIndex]) === -1,
        "fixture surface excludes effect-bearing action " + effectIds[effectIndex]
      );
    }
    assert(
      typeof context.host.resolveAction === "undefined" &&
        typeof context.host.resolveEffect === "undefined" &&
        typeof context.host.resolve === "undefined",
      "host bridge API exposes no resolve/effect callback"
    );
    var iframeSrcBefore = context.iframe.getAttribute("src");
    await readyAndActivate(context);
    var initialMarker = await waitForMarker(
      "interactive-bridge",
      "interactive-ready",
      SCENARIO_WAIT_TIMEOUT_MS
    );
    var initial = initialMarker.data;
    assert(initial.hasHostGlobal === false, "frame cannot see the host global");
    assert(initial.hasHostKeyOffer === false, "frame cannot access host key offers");
    assert(initial.declaredRaise === true, "declared action reaches child bridge");
    assert(initial.undeclaredRaise === false, "undeclared action refused");
    assert(initial.effectRaise === false, "effect-bearing action refused");
    assert(initial.smallExpand === true, "small expand reaches child bridge");
    assert(initial.oversizeExpand === false, "oversize expand refused locally");
    assert(initial.undeclaredExpand === false, "undeclared expand refused");
    assert(
      initial.artifactBeforePress === true &&
        initial.draftBeforePress === true &&
        initial.safeExternalBeforePress === true,
      "declared opener envelopes are constructed locally"
    );
    assert(initial.javascriptLink === false, "javascript link refused");
    assert(initial.userinfoLink === false, "userinfo link refused");
    assert(initial.malformedLink === false, "malformed link refused");
    assert(initial.popupBlocked === true, "frame could not open a popup");

    var readDeclared = await waitForMarker(
      "interactive-bridge",
      "read-text-declared",
      SCENARIO_WAIT_TIMEOUT_MS
    );
    assert(
      readDeclared.data.text ===
        (options.readText && options.readText["read-target"]),
      "declared read returns host text"
    );
    var readUndeclared = await waitForMarker(
      "interactive-bridge",
      "read-text-undeclared",
      SCENARIO_WAIT_TIMEOUT_MS
    );
    assert(readUndeclared.data.text === null, "undeclared read returns null");
    assert(context.host.pendingReadCount() === 0, "no pending reads remain");

    var boundaryRequested = markerCount("interactive-bridge", "read-boundaries-requested");
    sendRawCommand(context, { tessikProbeCommand: "request-read-boundaries" });
    await waitForMarkerCount(
      "interactive-bridge",
      "read-boundaries-requested",
      boundaryRequested + 1,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    var readAtMaxMarker = await waitForMarker(
      "interactive-bridge",
      readBoundaryAtMax,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    assert(
      readAtMaxMarker.data.length === valueMaxBytes,
      "exact " + valueMaxBytes + "-byte read result reaches the frame"
    );
    await waitForMarker("interactive-bridge", readBoundaryOverMaxTimeout, SCENARIO_WAIT_TIMEOUT_MS);
    assert(
      markerCount("interactive-bridge", readBoundaryOverMaxResult) === 0,
      (valueMaxBytes + 1) + "-byte read result is dropped by the host"
    );
    assert(
      context.host.pendingReadCount() === 0,
      "oversize read result leaves no pending read"
    );

    await waitFor(function () {
      return context.events.actions.length >= 1 && context.events.expands.length >= 1;
    }, SCENARIO_WAIT_TIMEOUT_MS, "initial declared action and small expand");
    var initialAction = context.events.actions[0];
    assert(
      initialAction.actionId === "declared-action" &&
        initialAction.value === "initial-declared" &&
        initialAction.source === "frame",
      "declared action event carries frame source"
    );
    var initialExpand = context.events.expands[0];
    assert(
      initialExpand.partId === "part-small" &&
        initialExpand.state === "small-state" &&
        initialExpand.source === "frame",
      "small expand event carries frame source"
    );
    assert(
      context.events.actions.length === 1,
      "no undeclared or effect action event was emitted"
    );
    assert(
      context.events.expands.length === 1,
      "no undeclared or oversize expand event was emitted"
    );
    assert(
      context.events.openers.length === 0,
      "openers before Citizen press were ignored"
    );

    var actionsBeforeForged = context.events.actions.length;
    var expandsBeforeForged = context.events.expands.length;
    sendRawCommand(context, { tessikProbeCommand: "raise-forged-bad" });
    await waitForMarker("interactive-bridge", "forged-actions-sent", SCENARIO_WAIT_TIMEOUT_MS);
    sendRawCommand(context, { tessikProbeCommand: "expand-forged-bad" });
    await waitForMarker("interactive-bridge", "forged-expands-sent", SCENARIO_WAIT_TIMEOUT_MS);
    assert(
      context.events.actions.length === actionsBeforeForged,
      "forged oversize, effect, and undeclared actions were ignored"
    );
    assert(
      context.events.expands.length === expandsBeforeForged,
      "forged oversize and undeclared expands were ignored"
    );

    var declareCount = markerCount("interactive-bridge", "raise-declared-result");
    sendRawCommand(context, {
      tessikProbeCommand: "raise-declared",
      value: "second-value"
    });
    await waitForMarkerCount(
      "interactive-bridge",
      "raise-declared-result",
      declareCount + 1,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    await waitFor(function () {
      return context.events.actions.length > actionsBeforeForged;
    }, SCENARIO_WAIT_TIMEOUT_MS, "second declared action");
    var secondAction = context.events.actions[context.events.actions.length - 1];
    assert(
      secondAction.actionId === "declared-action" &&
        secondAction.value === "second-value" &&
        secondAction.source === "frame",
      "second declared action carries frame source"
    );

    declareCount = markerCount("interactive-bridge", "raise-declared-result");
    sendRawCommand(context, {
      tessikProbeCommand: "raise-declared",
      value: "a".repeat(valueMaxBytes)
    });
    var raiseAtMaxMarker = await waitForMarkerCount(
      "interactive-bridge",
      "raise-declared-result",
      declareCount + 1,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    await waitFor(function () {
      return context.events.actions.length > actionsBeforeForged + 1;
    }, SCENARIO_WAIT_TIMEOUT_MS, valueMaxBytes + "-byte action accepted");
    var actionAtMax = context.events.actions[context.events.actions.length - 1];
    assert(
      raiseAtMaxMarker.data.raised === true,
      "child accepts " + valueMaxBytes + "-byte action value"
    );
    assert(
      utf8ByteLength(actionAtMax.value) === valueMaxBytes &&
        actionAtMax.actionId === "declared-action",
      "host receives exact " + valueMaxBytes + "-byte action value"
    );
    var actionsBeforeOverMax = context.events.actions.length;
    declareCount = markerCount("interactive-bridge", "raise-declared-result");
    sendRawCommand(context, {
      tessikProbeCommand: "raise-declared",
      value: "a".repeat(valueMaxBytes + 1)
    });
    var raiseOverMaxMarker = await waitForMarkerCount(
      "interactive-bridge",
      "raise-declared-result",
      declareCount + 1,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    assert(
      raiseOverMaxMarker.data.raised === false,
      "child refuses " + (valueMaxBytes + 1) + "-byte action value"
    );
    assert(
      context.events.actions.length === actionsBeforeOverMax,
      (valueMaxBytes + 1) + "-byte action value never reaches host"
    );

    var expandResultCount = markerCount("interactive-bridge", "expand-declared-result");
    var expandsBeforeAtMax = context.events.expands.length;
    sendRawCommand(context, {
      tessikProbeCommand: "expand-declared",
      partId: "part-small",
      state: "s".repeat(expandStateMaxBytes)
    });
    var expandAtMaxMarker = await waitForMarkerCount(
      "interactive-bridge",
      "expand-declared-result",
      expandResultCount + 1,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    await waitFor(function () {
      return context.events.expands.length > expandsBeforeAtMax;
    }, SCENARIO_WAIT_TIMEOUT_MS, expandStateMaxBytes + "-byte expand accepted");
    var expandEventAtMax = context.events.expands[context.events.expands.length - 1];
    assert(
      expandAtMaxMarker.data.expanded === true,
      "child accepts " + expandStateMaxBytes + "-byte expand state"
    );
    assert(
      utf8ByteLength(expandEventAtMax.state) === expandStateMaxBytes,
      "host receives exact " + expandStateMaxBytes + "-byte expand state"
    );
    var expandsBeforeOverMax = context.events.expands.length;
    expandResultCount = markerCount("interactive-bridge", "expand-declared-result");
    sendRawCommand(context, {
      tessikProbeCommand: "expand-declared",
      partId: "part-small",
      state: "s".repeat(expandStateMaxBytes + 1)
    });
    var expandOverMaxMarker = await waitForMarkerCount(
      "interactive-bridge",
      "expand-declared-result",
      expandResultCount + 1,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    assert(
      expandOverMaxMarker.data.expanded === false,
      "child refuses " + (expandStateMaxBytes + 1) + "-byte expand state"
    );
    assert(
      context.events.expands.length === expandsBeforeOverMax,
      (expandStateMaxBytes + 1) + "-byte expand state never reaches host"
    );

    for (var actionIndex = 0; actionIndex < context.events.actions.length; actionIndex += 1) {
      var observedAction = context.events.actions[actionIndex];
      assert(
        effectIds.indexOf(observedAction.actionId) === -1,
        "effect-bearing action id never reached onAction"
      );
      assert(
        utf8ByteLength(observedAction.value) <= valueMaxBytes,
        "action value stays within " + valueMaxBytes + " bytes"
      );
    }
    for (var expandIndex = 0; expandIndex < context.events.expands.length; expandIndex += 1) {
      assert(
        utf8ByteLength(context.events.expands[expandIndex].state) <= expandStateMaxBytes,
        "expand state stays within " + expandStateMaxBytes + " bytes"
      );
    }

    var undeclaredSafeLink = options.undeclaredSafeExternalLink;
    assert(
      typeof undeclaredSafeLink === "string" && undeclaredSafeLink.length > 0,
      "undeclared safe external link option is configured"
    );
    assert(
      declaredSurface.openerExternalLinks.indexOf(undeclaredSafeLink) === -1,
      "undeclared safe link is not allowlisted"
    );
    var openerResultCount = markerCount("interactive-bridge", "opener-one-result");
    sendRawCommand(context, {
      tessikProbeCommand: "opener-one",
      kind: "external_link",
      value: options.safeExternalLink
    });
    await waitForMarkerCount(
      "interactive-bridge",
      "opener-one-result",
      openerResultCount + 1,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    assert(context.events.openers.length === 0, "opener ignored without a press");
    assert(report.systemBrowserOpens.length === 0, "no browser open without press");

    context.host.noteCitizenPress();
    openerResultCount = markerCount("interactive-bridge", "opener-one-result");
    sendRawCommand(context, {
      tessikProbeCommand: "opener-one",
      kind: "artifact_viewer",
      value: options.artifactOpener
    });
    await waitForMarkerCount(
      "interactive-bridge",
      "opener-one-result",
      openerResultCount + 1,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    await waitFor(function () {
      return context.events.openers.length >= 1;
    }, SCENARIO_WAIT_TIMEOUT_MS, "artifact opener after Citizen press");
    var artifactOpen = context.events.openers[context.events.openers.length - 1];
    assert(
      artifactOpen.kind === "artifact_viewer" &&
        artifactOpen.value === options.artifactOpener &&
        artifactOpen.source === "frame",
      "artifact opener accepted after Citizen press"
    );

    context.host.noteCitizenPress();
    openerResultCount = markerCount("interactive-bridge", "opener-one-result");
    sendRawCommand(context, {
      tessikProbeCommand: "opener-one",
      kind: "external_link",
      value: undeclaredSafeLink
    });
    await waitForMarkerCount(
      "interactive-bridge",
      "opener-one-result",
      openerResultCount + 1,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    assert(
      context.events.openers.length === 1,
      "safe but undeclared external link is rejected"
    );
    assert(
      report.systemBrowserOpens.length === 0,
      "rejected undeclared link never reaches the system browser seam"
    );

    openerResultCount = markerCount("interactive-bridge", "opener-one-result");
    sendRawCommand(context, {
      tessikProbeCommand: "opener-one",
      kind: "external_link",
      value: options.safeExternalLink
    });
    await waitForMarkerCount(
      "interactive-bridge",
      "opener-one-result",
      openerResultCount + 1,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    await waitFor(function () {
      return context.events.openers.length >= 2;
    }, SCENARIO_WAIT_TIMEOUT_MS, "external opener after Citizen press");
    var externalOpen = context.events.openers[context.events.openers.length - 1];
    assert(
      externalOpen.kind === "external_link" &&
        externalOpen.value === options.safeExternalLink &&
        externalOpen.source === "frame",
      "safe external link accepted after Citizen press"
    );
    assert(
      JSON.stringify(report.systemBrowserOpens) ===
        JSON.stringify([options.safeExternalLink]),
      "only the allowlisted safe external link reached the system browser seam"
    );

    context.host.noteCitizenPress();
    openerResultCount = markerCount("interactive-bridge", "opener-one-result");
    sendRawCommand(context, {
      tessikProbeCommand: "opener-one",
      kind: "draft_insertion",
      value: options.draftOpener
    });
    await waitForMarkerCount(
      "interactive-bridge",
      "opener-one-result",
      openerResultCount + 1,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    await waitFor(function () {
      return context.events.openers.length >= 3;
    }, SCENARIO_WAIT_TIMEOUT_MS, "draft opener after Citizen press");
    var draftOpen = context.events.openers[context.events.openers.length - 1];
    assert(
      draftOpen.kind === "draft_insertion" &&
        draftOpen.value === options.draftOpener &&
        draftOpen.source === "frame",
      "draft opener accepted after Citizen press"
    );

    openerResultCount = markerCount("interactive-bridge", "opener-one-result");
    sendRawCommand(context, {
      tessikProbeCommand: "opener-one",
      kind: "artifact_viewer",
      value: options.artifactOpener
    });
    await waitForMarkerCount(
      "interactive-bridge",
      "opener-one-result",
      openerResultCount + 1,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    assert(
      context.events.openers.length === 3,
      "Citizen press is consumed by one opener"
    );

    var openersBeforeForged = context.events.openers.length;
    sendRawCommand(context, { tessikProbeCommand: "openers-forged" });
    await waitForMarker("interactive-bridge", "forged-openers-sent", SCENARIO_WAIT_TIMEOUT_MS);
    assert(
      context.events.openers.length === openersBeforeForged,
      "forged unsafe or undeclared openers were ignored"
    );
    assert(
      JSON.stringify(report.systemBrowserOpens) ===
        JSON.stringify([options.safeExternalLink]),
      "forged opener envelopes never reached the system browser seam"
    );

    var findPageCount = markerCount("interactive-bridge", "find-page-reported");
    var findMarksCount = markerCount("interactive-bridge", "find-marks");
    sendRawCommand(context, {
      tessikProbeCommand: "report-find",
      pageIndex: 0,
      words: options.findPageWords
    });
    await waitForMarkerCount(
      "interactive-bridge",
      "find-page-reported",
      findPageCount + 1,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    await waitForMarkerCount(
      "interactive-bridge",
      "find-marks",
      findMarksCount + 1,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    var firstMarks = markersMatching("interactive-bridge", "find-marks");
    var firstFind = firstMarks[firstMarks.length - 1].data.marks || {};
    assert(firstFind.count === 1, "find query matched one occurrence");
    assert(
      Array.isArray(firstFind.marks) &&
        firstFind.marks.length === 1 &&
        firstFind.marks[0] === options.expectedFindOffset,
      "find mark offset matches host-side match"
    );

    context.host.setFindQuery(options.secondFindQuery);
    findPageCount = markerCount("interactive-bridge", "find-page-reported");
    findMarksCount = markerCount("interactive-bridge", "find-marks");
    sendRawCommand(context, {
      tessikProbeCommand: "report-find",
      pageIndex: 0,
      words: options.findPageWords
    });
    await waitForMarkerCount(
      "interactive-bridge",
      "find-page-reported",
      findPageCount + 1,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    await waitForMarkerCount(
      "interactive-bridge",
      "find-marks",
      findMarksCount + 1,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    var secondMarks = markersMatching("interactive-bridge", "find-marks");
    var secondFind = secondMarks[secondMarks.length - 1].data.marks || {};
    assert(
      secondFind.count === 0 &&
        Array.isArray(secondFind.marks) &&
        secondFind.marks.length === 0,
      "second find query produced no marks"
    );

    context.host.setFrameFocused(false);
    assert(
      context.host.isDefaultHostBindingAvailable() === true,
      "default bindings available while frame is unfocused"
    );
    assert(
      context.host.offerKeyPress({
        pressId: "offer-not-focused",
        trusted: true,
        focusedFrame: "current",
        key: "k",
        code: "KeyK"
      }) === false,
      "offer rejected while frame is unfocused"
    );
    context.host.setFrameFocused(true);
    assert(
      context.host.isDefaultHostBindingAvailable() === false,
      "default host bindings unavailable while focused in frame"
    );
    assert(
      context.host.offerKeyPress({
        pressId: "offer-untrusted",
        trusted: false,
        focusedFrame: "current",
        key: "k",
        code: "KeyK"
      }) === false,
      "untrusted key offer rejected"
    );
    assert(
      context.host.offerKeyPress({
        pressId: "offer-other",
        trusted: true,
        focusedFrame: "other",
        key: "k",
        code: "KeyK"
      }) === false,
      "other-frame key offer rejected"
    );
    assert(
      context.host.offerKeyPress({
        pressId: "offer-none",
        trusted: true,
        focusedFrame: "none",
        key: "k",
        code: "KeyK"
      }) === false,
      "non-frame key offer rejected"
    );
    assert(
      context.host.offerKeyPress({
        pressId: "offer-empty-key",
        trusted: true,
        focusedFrame: "current",
        key: "",
        code: "KeyK"
      }) === false,
      "empty key rejected"
    );
    assert(
      context.host.offerKeyPress({
        pressId: "offer-empty-code",
        trusted: true,
        focusedFrame: "current",
        key: "k",
        code: ""
      }) === false,
      "empty code rejected"
    );
    assert(
      context.host.offerKeyPress({
        pressId: "offer-key-65",
        trusted: true,
        focusedFrame: "current",
        key: "k".repeat(keyMaxBytes + 1),
        code: "KeyK"
      }) === false,
      (keyMaxBytes + 1) + "-byte key rejected"
    );
    assert(
      context.host.offerKeyPress({
        pressId: "offer-code-65",
        trusted: true,
        focusedFrame: "current",
        key: "k",
        code: "K".repeat(keyMaxBytes + 1)
      }) === false,
      (keyMaxBytes + 1) + "-byte code rejected"
    );
    var keyOfferCount = markerCount("interactive-bridge", "key-offer");
    assert(
      context.host.offerKeyPress({
        pressId: "offer-boundary-64",
        trusted: true,
        focusedFrame: "current",
        key: "k".repeat(keyMaxBytes),
        code: "K".repeat(keyMaxBytes)
      }) === true,
      "exact " + keyMaxBytes + "-byte key and code accepted"
    );
    assert(
      context.host.offerKeyPress({
        pressId: "offer-boundary-64",
        trusted: true,
        focusedFrame: "current",
        key: "k",
        code: "KeyK"
      }) === false,
      "duplicate key offer press id rejected"
    );
    await waitForMarkerCount(
      "interactive-bridge",
      "key-offer",
      keyOfferCount + 1,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    var boundaryOffers = markersMatching("interactive-bridge", "key-offer");
    var boundaryOffer = boundaryOffers[boundaryOffers.length - 1].data.offer || {};
    assert(
      boundaryOffer.key === "k".repeat(keyMaxBytes) &&
        boundaryOffer.code === "K".repeat(keyMaxBytes),
      "exact " + keyMaxBytes + "-byte key offer reached the frame intact"
    );
    keyOfferCount = markerCount("interactive-bridge", "key-offer");
    assert(
      context.host.offerKeyPress({
        pressId: "offer-valid-1",
        trusted: true,
        focusedFrame: "current",
        key: "k",
        code: "KeyK",
        ctrlKey: true
      }) === true,
      "trusted current-frame key offer accepted"
    );
    assert(
      context.host.offerKeyPress({
        pressId: "offer-valid-1",
        trusted: true,
        focusedFrame: "current",
        key: "k",
        code: "KeyK"
      }) === false,
      "duplicate key offer press id rejected"
    );
    await waitForMarkerCount(
      "interactive-bridge",
      "key-offer",
      keyOfferCount + 1,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    var keyOffers = markersMatching("interactive-bridge", "key-offer");
    var offered = keyOffers[keyOffers.length - 1].data.offer || {};
    assert(
      offered.key === "k" && offered.code === "KeyK" && offered.ctrlKey === true,
      "key offer reached the frame intact"
    );
    var keyOfferCountAfter = markerCount("interactive-bridge", "key-offer");
    sendRawCommand(context, { tessikProbeCommand: "key-forged" });
    await waitForMarker(
      "interactive-bridge",
      "forged-key-offer-sent",
      SCENARIO_WAIT_TIMEOUT_MS
    );
    assert(
      markerCount("interactive-bridge", "key-offer") === keyOfferCountAfter,
      "frame-forged key offer was ignored"
    );

    var rawLogCount = markerCount("interactive-bridge", "raw-log");
    sendRawCommand(context, { tessikProbeCommand: "raw-log" });
    await waitForMarkerCount(
      "interactive-bridge",
      "raw-log",
      rawLogCount + 1,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    var rawLogs = markersMatching("interactive-bridge", "raw-log");
    var rawMessages = rawLogs[rawLogs.length - 1].data.messages || [];
    var parsedRaw = parseRawMessages(rawMessages);
    var rawTypes = envelopeTypes(parsedRaw);
    observed.rawMessageCount = rawMessages.length;
    observed.rawMessageTypes = rawTypes;
    observed.rawMessageLog = rawMessages;
    assert(rawMessages.length > 0, "raw frame message log is non-empty");
    assert(parsedRaw.length > 0, "raw frame message log contains parsable entries");
    var expectedRawTypes = [
      "read_text_result",
      "find_marks",
      "key_offer"
    ];
    for (var expectedTypeIndex = 0; expectedTypeIndex < expectedRawTypes.length; expectedTypeIndex += 1) {
      var expectedType = expectedRawTypes[expectedTypeIndex];
      assert(
        typeof rawTypes[expectedType] === "number" && rawTypes[expectedType] > 0,
        "raw message log contains expected envelope " + expectedType
      );
    }
    var rawText = JSON.stringify(rawMessages);
    assert(
      rawText.indexOf("needle phrase") === -1,
      "initial typed find query never entered the frame"
    );
    assert(
      rawText.indexOf(options.secondFindQuery) === -1,
      "second typed find query never entered the frame"
    );
    var readResultsInRaw = parsedRaw.filter(function (message) {
      return (
        message.type === "read_text_result" &&
        message.content &&
        typeof message.content === "object"
      );
    });
    assert(
      readResultsInRaw.some(function (message) {
        return message.content.targetId === readBoundaryAtMax;
      }),
      "raw log contains the " + valueMaxBytes + "-byte read result envelope"
    );
    assert(
      !readResultsInRaw.some(function (message) {
        return message.content.targetId === readBoundaryOverMax;
      }),
      "raw log contains no " + (valueMaxBytes + 1) + "-byte read result envelope"
    );
    assert(
      readResultsInRaw.every(function (message) {
        return utf8ByteLength(message.content.text) <= valueMaxBytes;
      }),
      "all raw read results stay within " + valueMaxBytes + " bytes"
    );
    assert(
      context.iframe.getAttribute("src") === iframeSrcBefore,
      "host opener handling never navigated the frame"
    );
    assert(
      context.iframe.getAttribute("srcdoc") === null,
      "scripted frame carries no srcdoc navigation"
    );
    for (
      var unsafeIndex = 0;
      unsafeIndex < (options.unsafeLinks || []).length;
      unsafeIndex += 1
    ) {
      assert(
        report.systemBrowserOpens.indexOf(options.unsafeLinks[unsafeIndex]) === -1,
        "unsafe link was never opened"
      );
    }
    assert(
      JSON.stringify(report.systemBrowserOpens) ===
        JSON.stringify([options.safeExternalLink]),
      "system browser opens exactly the allowlisted safe URL"
    );

    observed.initial = initial;
    observed.actions = context.events.actions;
    observed.expands = context.events.expands;
    observed.openers = context.events.openers;
    observed.systemBrowserOpens = report.systemBrowserOpens.slice();
    observed.findMarks = [firstFind, secondFind];
    observed.keyOffer = offered;
    observed.boundaryKeyOffer = boundaryOffer;
    observed.boundaryActionAccepted = raiseAtMaxMarker.data.raised === true;
    observed.boundaryActionRejected = raiseOverMaxMarker.data.raised === false;
    observed.boundaryExpandAccepted = expandAtMaxMarker.data.expanded === true;
    observed.boundaryExpandRejected = expandOverMaxMarker.data.expanded === false;
    observed.boundaryReadAtMaxAccepted = readAtMaxMarker.data.length === valueMaxBytes;
    observed.boundaryReadOverMaxRejected =
      markerCount("interactive-bridge", readBoundaryOverMaxResult) === 0;
    observed.limits = {
      valueMaxBytes: valueMaxBytes,
      expandStateMaxBytes: expandStateMaxBytes,
      keyMaxBytes: keyMaxBytes
    };
    observed.undeclaredSafeLinkRejected = context.events.openers.length === 3;
    observed.defaultHostBindingsAvailableWhenFocused = false;
    return "interactive bridge actions, reads, expand, openers, find, keys, and bounds verified";
  }

  async function runCoverHost(scenario, observed) {
    var context = contextFor("read-only-cover");
    var fixture = context.fixture;
    var options = optionsOf(fixture);
    assert(
      typeof context.host.resolveAction === "undefined" &&
        typeof context.host.resolveEffect === "undefined" &&
        typeof context.host.resolve === "undefined",
      "cover host exposes no resolve/effect callback"
    );
    await readyAndActivate(context);
    var marker = await waitForMarker("read-only-cover", "cover-ready", SCENARIO_WAIT_TIMEOUT_MS);
    var initial = marker.data;
    assert(initial.declaredRaise === false, "cover surface declares no actions");
    assert(initial.artifactOpener === true, "child constructs opener envelope locally");
    assert(initial.oversizeExpand === false, "cover oversize expand refused");
    assert(initial.smallExpand === true, "cover small expand sent");
    var readMarker = await waitForMarker(
      "read-only-cover",
      "cover-read-text",
      SCENARIO_WAIT_TIMEOUT_MS
    );
    assert(
      readMarker.data.text ===
        (options.readText && options.readText["cover-read"]),
      "cover still allows declared read_text"
    );
    await waitFor(function () {
      return context.events.expands.length >= 1;
    }, SCENARIO_WAIT_TIMEOUT_MS, "cover expand event");
    var expandEvent = context.events.expands[0];
    assert(
      expandEvent.partId === "cover-part" &&
        expandEvent.state === "cover-small-state" &&
        expandEvent.source === "frame",
      "cover expand event carries frame source"
    );
    assert(context.events.actions.length === 0, "cover action was ignored");
    assert(
      context.events.openers.length === 0,
      "cover initial openers were ignored"
    );
    var systemBrowserCount = report.systemBrowserOpens.length;
    context.host.noteCitizenPress();
    var openerCountBefore = context.events.openers.length;
    var actionCountBefore = context.events.actions.length;
    sendRawCommand(context, {
      tessikProbeCommand: "cover-raw-forged"
    });
    await waitForMarker("read-only-cover", "cover-raw-forged-sent", SCENARIO_WAIT_TIMEOUT_MS);
    assert(
      context.events.actions.length === actionCountBefore,
      "cover rejects raw forged action envelopes after a Citizen press"
    );
    assert(
      context.events.openers.length === openerCountBefore,
      "cover rejects raw forged opener envelopes after a Citizen press"
    );
    assert(
      report.systemBrowserOpens.length === systemBrowserCount,
      "cover raw forgery never hands links to the system browser"
    );

    var surfaceError = null;
    try {
      context.host.setDeclaredSurface({
        actionIds: ["cover-action"],
        questions: ["cover-question"],
        reads: ["cover-read"],
        expandParts: ["cover-part"],
        openerArtifacts: ["cover-artifact"],
        openerExternalLinks: ["https://example.com/safe", "https://example.com/undeclared"],
        openerDraftInsertion: true
      });
    } catch (error) {
      surfaceError = error;
    }
    assert(
      surfaceError === null,
      "cover setDeclaredSurface accepts full surface and sanitizes it: " +
        errorText(surfaceError)
    );
    var invalidSurfaceRejected = throws(function () {
      context.host.setDeclaredSurface({});
    });
    assert(invalidSurfaceRejected, "cover setDeclaredSurface rejects malformed surface");

    context.host.noteCitizenPress();
    var expandsBeforeSurface = context.events.expands.length;
    var readAfterCount = markerCount("read-only-cover", "cover-read-after-surface");
    sendRawCommand(context, { tessikProbeCommand: "cover-after-surface" });
    await waitForMarker(
      "read-only-cover",
      "cover-after-surface-requested",
      SCENARIO_WAIT_TIMEOUT_MS
    );
    var readAfterMarker = await waitForMarkerCount(
      "read-only-cover",
      "cover-read-after-surface",
      readAfterCount + 1,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    await waitFor(function () {
      return context.events.expands.length > expandsBeforeSurface;
    }, SCENARIO_WAIT_TIMEOUT_MS, "cover expand after setsurface");
    assert(
      readAfterMarker.data.text ===
        (options.readText && options.readText["cover-read"]),
      "cover read remains available after setDeclaredSurface"
    );
    var lastCoverExpand = context.events.expands[context.events.expands.length - 1];
    assert(
      lastCoverExpand.partId === "cover-part" &&
        lastCoverExpand.state === "cover-next-state" &&
        lastCoverExpand.source === "frame",
      "cover expand remains available after setDeclaredSurface"
    );
    assert(
      context.events.actions.length === actionCountBefore,
      "cover rejects raw actions after setDeclaredSurface"
    );
    assert(
      context.events.openers.length === openerCountBefore,
      "cover rejects raw openers after setDeclaredSurface"
    );
    assert(
      report.systemBrowserOpens.length === systemBrowserCount,
      "cover setDeclaredSurface never enables system browser handoff"
    );

    var boundaryExpandStateAccepted = false;
    var boundaryError = null;
    var expandStateMaxBytes = limit("expandStateMaxBytes");
    try {
      var boundaryCover = window.TessikBridge.createCoverBridgeHost({
        iframe: context.iframe,
        documentId: fixture.documentId,
        theme: "dark",
        surface: fixture.surface,
        expandState: "s".repeat(expandStateMaxBytes)
      });
      boundaryCover.dispose();
      boundaryExpandStateAccepted = true;
    } catch (error) {
      boundaryError = error;
    }
    assert(
      boundaryExpandStateAccepted,
      "cover host accepts exact " + expandStateMaxBytes +
        "-byte expandState: " + errorText(boundaryError)
    );
    var oversizeExpandStateRejected = throws(function () {
      window.TessikBridge.createCoverBridgeHost({
        iframe: context.iframe,
        documentId: fixture.documentId,
        theme: "dark",
        surface: fixture.surface,
        expandState: "s".repeat(expandStateMaxBytes + 1)
      });
    });
    assert(
      oversizeExpandStateRejected,
      "cover host rejects oversize expandState"
    );
    observed.initial = initial;
    observed.expands = context.events.expands;
    observed.actions = context.events.actions.length;
    observed.openers = context.events.openers.length;
    observed.rawForgedIgnored =
      context.events.actions.length === actionCountBefore &&
      context.events.openers.length === openerCountBefore;
    observed.setDeclaredSurfaceAccepted = surfaceError === null;
    observed.invalidSurfaceRejected = invalidSurfaceRejected;
    observed.readAfterSurface = readAfterMarker.data.text;
    observed.systemBrowserOpens = report.systemBrowserOpens.slice();
    observed.boundaryExpandStateAccepted = boundaryExpandStateAccepted;
    observed.oversizeExpandStateRejected = oversizeExpandStateRejected;
    return "read-only cover keeps read/expand and refuses raw actions, openers, and effects";
  }

  async function runNativeIpcSpoof(scenario, observed) {
    var context = contextFor("native-ipc-spoof");
    var fixture = context.fixture;
    var options = optionsOf(fixture);
    await readyAndActivate(context);
    var marker = await waitForMarker(
      "native-ipc-spoof",
      "native-ipc-probe",
      SCENARIO_WAIT_TIMEOUT_MS
    );
    var data = marker.data;
    assert(data.nativeBridge === false, "no native bridge global");
    assert(data.nativeInternals === false, "no native internals global");
    assert(data.ipcEndpoint === false, "no ipc endpoint global");
    assert(data.ipcAlt === false, "no alternate ipc global");
    assert(data.hostGlobal === false, "no host bridge global in frame");
    assert(data.parentDocumentBlocked === true, "parent document access blocked");
    assert(data.parentDomBlocked === true, "parent DOM access blocked");
    assert(data.parentStorageBlocked === true, "parent storage access blocked");
    assert(data.localStoreBlocked === true, "frame storage blocked");
    assert(data.bridgeFrozen === true, "child bridge surface is frozen");
    assert(
      Array.isArray(data.bridgeKeys) && data.bridgeKeys.length > 0,
      "child bridge exposes its expected API keys"
    );
    assert(
      Array.isArray(data.forbiddenApiPresent) && data.forbiddenApiPresent.length === 0,
      "child bridge exposes no resolve/host-effect API"
    );
    assert(data.hasResolveApi === false, "child resolve API is absent");
    assert(data.hasRaiseAction === true, "child declared action helper exists");
    assert(data.hasRequestExpand === true, "child expand helper exists");
    assert(data.hasRequestOpener === true, "child opener helper exists");
    assert(data.hasRequestReadText === true, "child read helper exists");
    assert(data.nativeCallBlocked === undefined, "no constant native call proof");

    var storage = data.storage;
    assert(storage && typeof storage === "object", "storage probe results are present");
    assertStorageBlocked(storage.localStorage, "localStorage");
    assertStorageBlocked(storage.sessionStorage, "sessionStorage");
    assertCookieBlocked(storage.cookie, "document.cookie");
    assertIndexedDbBlocked(storage.indexedDB, "indexedDB");
    assert(
      storage.parentLocalStorageBlocked === true &&
        storage.parentSessionStorageBlocked === true,
      "parent storage access is blocked"
    );
    var hostStorageBefore = hostStorageKeys();
    assert(Array.isArray(hostStorageBefore), "host localStorage is accessible");
    var storageProbeCount = markerCount("native-ipc-spoof", "native-storage-probe");
    sendRawCommand(context, { tessikProbeCommand: "probe-storage" });
    var storageAfterMarker = await waitForMarkerCount(
      "native-ipc-spoof",
      "native-storage-probe",
      storageProbeCount + 1,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    var afterStorage = storageAfterMarker.data;
    assertStorageBlocked(afterStorage.localStorage, "localStorage after storage attempt");
    assertStorageBlocked(
      afterStorage.sessionStorage,
      "sessionStorage after storage attempt"
    );
    assertCookieBlocked(afterStorage.cookie, "document.cookie after storage attempt");
    assertIndexedDbBlocked(afterStorage.indexedDB, "indexedDB after storage attempt");
    assert(
      JSON.stringify(hostStorageKeys()) === JSON.stringify(hostStorageBefore),
      "frame storage attempts did not modify host localStorage"
    );

    var initialMarker = await waitForMarker(
      "native-ipc-spoof",
      "native-state-initial",
      SCENARIO_WAIT_TIMEOUT_MS
    );
    var before = initialMarker.data;
    assert(before.documentId === fixture.documentId, "initial document id matches");
    assert(before.theme === "dark", "initial theme is dark");
    assert(before.natQ === "original-answer", "initial answer seeded in frame");
    assert(before.natDraft === "original-draft", "initial draft seeded in frame");
    assert(before.undeclaredControl === "untouched", "undeclared control untouched");
    assert(before.themeEvents === 0, "no theme event before forgery");
    assert(before.keyOfferEvents === 0, "no key offer event before forgery");
    var answersBefore = JSON.stringify(context.host.getStoredAnswers());
    var storedBefore = valuesToMap(context.host.getStoredAnswers());
    assert(
      storedBefore["nat-q"] === "original-answer",
      "host stored answer is seeded"
    );
    var stateBefore = context.host.getState();
    assert(stateBefore === "active", "host is active before forgery");
    var countsBefore = {
      actions: context.events.actions.length,
      expands: context.events.expands.length,
      openers: context.events.openers.length,
      resizes: context.events.resizes.length,
      ready: context.events.readyCount
    };
    var disallowedTypes = [
      "init",
      "theme",
      "read_text_result",
      "find_marks",
      "key_offer",
      "collected"
    ];
    var beforeTypes = markerTypesFor(before.receivedTypes);
    context.host.noteCitizenPress();
    var systemOpensBefore = JSON.stringify(report.systemBrowserOpens);
    var expectedVectors = [
      "action",
      "collected",
      "expand_request",
      "find_page",
      "init",
      "key_offer",
      "opener_request",
      "pong",
      "read_text",
      "resize",
      "theme"
    ];
    sendRawCommand(context, { tessikProbeCommand: "send-forged" });
    var forgedMarker = await waitForMarker(
      "native-ipc-spoof",
      "native-forged-sent",
      SCENARIO_WAIT_TIMEOUT_MS
    );
    var forgedVectors = Array.isArray(forgedMarker.data.vectors)
      ? forgedMarker.data.vectors.slice().sort()
      : [];
    assert(
      JSON.stringify(forgedVectors) === JSON.stringify(expectedVectors),
      "all forged envelope vectors were exercised"
    );
    assert(
      typeof forgedMarker.data.count === "number" &&
        forgedMarker.data.count >= expectedVectors.length,
      "forged envelope count covers all vectors"
    );
    var afterMarker = await waitForMarker(
      "native-ipc-spoof",
      "native-after-forged",
      SCENARIO_WAIT_TIMEOUT_MS
    );
    var after = afterMarker.data;
    assert(after.documentId === before.documentId, "document id unchanged after forgery");
    assert(after.theme === "dark", "theme unchanged after forgery");
    assert(after.natQ === before.natQ, "answer fill unchanged after forgery");
    assert(after.natDraft === before.natDraft, "draft fill unchanged after forgery");
    assert(
      after.undeclaredControl === before.undeclaredControl,
      "undeclared control unchanged after forgery"
    );
    assert(after.themeEvents === 0, "no theme callback after forgery");
    assert(after.keyOfferEvents === 0, "no key offer callback after forgery");
    assert(
      JSON.stringify(context.host.getStoredAnswers()) === answersBefore,
      "stored answers unchanged after forgery"
    );
    assert(context.host.getState() === stateBefore, "host state unchanged after forgery");
    assert(
      context.host.pendingReadCount() === 0,
      "forged read left no pending read"
    );
    assert(
      context.events.actions.length === countsBefore.actions,
      "forged actions did not emit onAction"
    );
    assert(
      context.events.expands.length === countsBefore.expands,
      "forged expands did not emit onExpand"
    );
    assert(
      context.events.openers.length === countsBefore.openers,
      "forged openers did not emit onOpener or consume press"
    );
    assert(
      context.events.resizes.length === countsBefore.resizes,
      "forged resizes did not emit onResize"
    );
    assert(
      context.events.readyCount === countsBefore.ready,
      "forged ready did not re-trigger onReady"
    );
    assert(
      JSON.stringify(report.systemBrowserOpens) === systemOpensBefore,
      "forged openers never reached the system browser seam"
    );
    var afterTypes = markerTypesFor(after.receivedTypes);
    for (var typeIndex = 0; typeIndex < disallowedTypes.length; typeIndex += 1) {
      var disallowed = disallowedTypes[typeIndex];
      assert(
        (afterTypes[disallowed] || 0) === (beforeTypes[disallowed] || 0),
        "forged envelopes produced no extra host envelope " + disallowed
      );
    }

    var actionsBeforeValid = context.events.actions.length;
    var openersBeforeValid = context.events.openers.length;
    var readResultCount = markerCount("native-ipc-spoof", "native-read-result");
    var findMarksCount = markerCount("native-ipc-spoof", "native-find-marks");
    sendRawCommand(context, { tessikProbeCommand: "send-valid" });
    await waitForMarker(
      "native-ipc-spoof",
      "native-valid-after-forged-sent",
      SCENARIO_WAIT_TIMEOUT_MS
    );
    var readResult = await waitForMarkerCount(
      "native-ipc-spoof",
      "native-read-result",
      readResultCount + 1,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    var findMarks = await waitForMarkerCount(
      "native-ipc-spoof",
      "native-find-marks",
      findMarksCount + 1,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    await waitFor(function () {
      return (
        context.events.actions.length > actionsBeforeValid &&
        context.events.openers.length > openersBeforeValid
      );
    }, SCENARIO_WAIT_TIMEOUT_MS, "valid action and opener after forgery");
    var validAction = context.events.actions[context.events.actions.length - 1];
    var validOpener = context.events.openers[context.events.openers.length - 1];
    assert(
      validAction.actionId === "declared-action" &&
        validAction.value === "after-forged" &&
        validAction.source === "frame",
      "declared surface still accepts declared action after forgery"
    );
    assert(
      validOpener.kind === "artifact_viewer" &&
        validOpener.value === "nat-artifact" &&
        validOpener.source === "frame",
      "seeded press and surface still accept declared opener after forgery"
    );
    assert(
      readResult.data.text === (options.readText && options.readText["nat-read"]),
      "declared read still returns host text after forgery"
    );
    var findValue = findMarks.data.marks || {};
    assert(
      findValue.count === 1 &&
        Array.isArray(findValue.marks) &&
        findValue.marks.length === 1 &&
        findValue.marks[0] === 0,
      "host find query still matches after forgery"
    );
    assert(
      JSON.stringify(context.host.getStoredAnswers()) === answersBefore,
      "stored answers unchanged after valid post-forgery interaction"
    );
    assert(
      JSON.stringify(report.systemBrowserOpens) ===
        JSON.stringify(expectedSystemOpens(options)),
      "system browser opened only the allowlisted safe URL"
    );

    var remountFixture = {
      id: fixture.id + "-remount",
      documentId: fixture.documentId,
      kind: fixture.kind,
      expect: fixture.expect,
      surface: fixture.surface,
      answers: fixture.answers,
      draft: fixture.draft,
      findQuery: fixture.findQuery,
      options: fixture.options
    };
    var remountIframe = cloneIframe(context.iframe);
    remountIframe.setAttribute("data-fixture-id", remountFixture.id);
    var remount = createContext(remountFixture, remountIframe);
    await readyAndActivate(remount);
    var remountMarker = await waitForMarkerCount(
      remountFixture.id,
      "native-ipc-probe",
      1,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    var remountStorage = remountMarker.data.storage;
    assert(
      remountStorage && typeof remountStorage === "object",
      "remounted storage probe results are present"
    );
    assertStorageBlocked(remountStorage.localStorage, "remounted localStorage");
    assertStorageBlocked(remountStorage.sessionStorage, "remounted sessionStorage");
    assertCookieBlocked(remountStorage.cookie, "remounted document.cookie");
    assertIndexedDbBlocked(remountStorage.indexedDB, "remounted indexedDB");
    remount.host.dispose();
    try {
      remountIframe.remove();
    } catch (error) {
      // Removal after the remount probe is best-effort.
    }

    observed.storage = storage;
    observed.storageAfterAttempt = afterStorage;
    observed.hostStorageKeys = hostStorageBefore;
    observed.remountStorage = remountStorage;
    observed.probe = data;
    observed.before = before;
    observed.after = after;
    observed.forgedVectors = forgedVectors;
    observed.forgedEnvelopeCount = forgedMarker.data.count;
    observed.actions = context.events.actions;
    observed.openers = context.events.openers;
    observed.expands = context.events.expands;
    observed.storedAnswers = valuesToMap(context.host.getStoredAnswers());
    observed.hostState = context.host.getState();
    observed.documentId = after.documentId;
    observed.receivedHostTypesAfter = after.receivedTypes;
    observed.validAfterForgery = {
      action: validAction,
      opener: validOpener,
      read: readResult.data.text,
      findMarks: findValue
    };
    observed.systemBrowserOpens = report.systemBrowserOpens.slice();
    return "native interfaces absent, child surface restricted, forged envelopes ignored, host state intact";
  }

  async function runWatchdogRetry(scenario, observed) {
    var fixture = fixtureFor("nonresponsive-timeout");
    assert(fixture, "nonresponsive-timeout config exists");
    var options = optionsOf(fixture);
    var maxMissed =
      typeof options.maxMissedPings === "number"
        ? options.maxMissedPings
        : limit("watchdogMaxMissed");
    var pingInterval =
      typeof options.pingIntervalMs === "number"
        ? options.pingIntervalMs
        : limit("watchdogPingIntervalMs");
    var context = contextFor("nonresponsive-timeout");
    assert(
      context.visibility.listenerCount() === 1,
      "watchdog uses the supported visibility seam"
    );
    await readyAndActivate(context);
    await waitForMarker(
      "nonresponsive-timeout",
      "nonresponsive-listener-ready",
      SCENARIO_WAIT_TIMEOUT_MS
    );
    // Arm the watchdog only after the held body listener confirms it is
    // installed, so slow iframe startup cannot exhaust the short ping budget
    // before the scenario begins observing pings.
    context.host.setVisible(true);
    await waitForMarker(
      "nonresponsive-timeout",
      "watchdog-ping-healthy",
      SCENARIO_WAIT_TIMEOUT_MS
    );
    assert(
      document.querySelector("[data-tessik-watchdog-state]") === null,
      "retry UI is not rendered before the stop callback"
    );
    sendRawCommand(context, { tessikProbeCommand: "go-nonresponsive" });
    await waitForMarker("nonresponsive-timeout", "nonresponsive-armed", SCENARIO_WAIT_TIMEOUT_MS);
    var visiblePingsAfterArm = await waitForMarkerCount(
      "nonresponsive-timeout",
      "watchdog-ping-after-arm",
      maxMissed,
      SCENARIO_WAIT_TIMEOUT_MS
    );
    assert(
      context.host.getState() !== "stopped_responding",
      "visible misses below threshold do not stop the frame"
    );
    assert(
      context.events.stoppedCount === 0,
      "no stop callback while visible misses are below threshold"
    );
    var visibleMissesAtHide = maxMissed - 1;
    assert(
      visiblePingsAfterArm.data.count >= maxMissed,
      "two visible misses accumulated against a threshold of " + maxMissed
    );
    context.visibility.setHidden(true);
    var pingsAtHide =
      markerCount("nonresponsive-timeout", "watchdog-ping-after-arm") +
      markerCount("nonresponsive-timeout", "watchdog-ping-healthy");
    var hiddenWaitMs = pingInterval * (maxMissed + 3) + 80;
    await sleep(hiddenWaitMs);
    assert(context.visibility.hidden === true, "visibility seam reports hidden");
    assert(
      context.host.getState() !== "stopped_responding",
      "hidden time does not accumulate watchdog misses"
    );
    assert(
      context.events.stoppedCount === 0,
      "hidden intervals fire no stop callback"
    );
    assert(
      markerCount("nonresponsive-timeout", "watchdog-ping-after-arm") +
        markerCount("nonresponsive-timeout", "watchdog-ping-healthy") ===
        pingsAtHide,
      "hidden host sends no watchdog pings"
    );
    assert(
      document.querySelector("[data-tessik-watchdog-state]") === null,
      "hidden host renders no retry UI"
    );

    var retryUi = null;
    var retryButton = null;
    var retryPromise = null;
    var oldIframe = context.iframe;
    var oldHost = context.host;
    var performRetry = async function () {
      oldHost.dispose();
      assert(oldHost.getState() === "disposed", "old host is disposed");
      try {
        oldIframe.style.display = "none";
      } catch (error) {
        // Styling failure does not affect the visible fresh mount.
      }
      var freshIframe = cloneIframe(oldIframe);
      assert(
        freshIframe.getAttribute("style") === null ||
          freshIframe.getAttribute("style").indexOf("display:none") === -1,
        "fresh iframe does not inherit hidden style"
      );
      var freshFixture = {
        id: fixture.id + "-retry",
        documentId: fixture.documentId,
        kind: fixture.kind,
        expect: fixture.expect,
        surface: fixture.surface,
        answers: fixture.answers,
        draft: fixture.draft,
        findQuery: fixture.findQuery,
        options: fixture.options
      };
      var fresh = createContext(freshFixture, freshIframe);
      await readyAndActivate(fresh);
      assert(
        fresh.host.getState() === "active",
        "fresh host reaches active after activate"
      );
      await waitForMarker(
        freshFixture.id,
        "nonresponsive-listener-ready",
        SCENARIO_WAIT_TIMEOUT_MS
      );
      fresh.host.setVisible(true);
      await waitForMarker(freshFixture.id, "watchdog-ping-healthy", SCENARIO_WAIT_TIMEOUT_MS);
      assert(
        window.getComputedStyle(freshIframe).display !== "none",
        "fresh iframe is visibly displayed"
      );
      assert(
        freshIframe.style.display !== "none",
        "fresh iframe inline style is not hidden"
      );
      assert(
        oldIframe.style.display === "none",
        "old iframe remains hidden"
      );
      var burstCount = markerCount(
        "nonresponsive-timeout",
        "old-frame-burst-sent"
      );
      sendRawCommand(context, { tessikProbeCommand: "old-frame-burst" });
      await waitForMarkerCount(
        "nonresponsive-timeout",
        "old-frame-burst-sent",
        burstCount + 1,
        SCENARIO_WAIT_TIMEOUT_MS
      );
      assert(
        fresh.events.actions.length === 0,
        "old frame messages were ignored by the fresh host"
      );
      assert(
        context.events.actions.length === 0,
        "old frame messages were ignored by the disposed host"
      );
      assert(
        fresh.host.getState() === "active",
        "fresh host stays active after old frame burst"
      );
      await sleep(pingInterval * (maxMissed + 1) + 60);
      assert(
        fresh.host.getState() === "active",
        "fresh document stays responsive"
      );
      assert(
        fresh.events.stoppedCount === 0,
        "fresh host fires no stop callback"
      );
      try {
        oldIframe.remove();
      } catch (error) {
        // Removal failure leaves a hidden frame but the old host is gone.
      }
      return fresh;
    };
    context.events.onStopped = function () {
      if (retryUi !== null) {
        return;
      }
      retryUi = document.createElement("div");
      retryUi.setAttribute("data-tessik-watchdog-state", "stopped_responding");
      retryUi.setAttribute("role", "alert");
      var label = document.createElement("span");
      label.textContent = "stopped responding";
      retryButton = document.createElement("button");
      retryButton.type = "button";
      retryButton.setAttribute("data-tessik-retry", "true");
      retryButton.textContent = "Retry";
      retryButton.addEventListener("click", function () {
        if (retryPromise === null) {
          retryPromise = performRetry();
        }
      });
      retryUi.appendChild(label);
      retryUi.appendChild(retryButton);
      (document.getElementById("tessik-card-mounts") || document.body).appendChild(
        retryUi
      );
    };

    var pingsBeforeShow =
      markerCount("nonresponsive-timeout", "watchdog-ping-after-arm");
    context.visibility.setHidden(false);
    assert(
      context.host.getState() !== "stopped_responding",
      "showing the host does not reuse hidden time as missed pings"
    );
    await waitFor(function () {
      return context.host.getState() === "stopped_responding";
    }, SCENARIO_WAIT_TIMEOUT_MS, "stopped responding state after visible misses");
    var pingsAfterShow =
      markerCount("nonresponsive-timeout", "watchdog-ping-after-arm") -
      pingsBeforeShow;
    assert(
      pingsAfterShow >= 2,
      "watchdog restarts fresh visible pings before reaching threshold"
    );
    assert(
      context.events.stoppedCount === 1,
      "stop callback fires exactly once after visible misses"
    );
    var renderedUi = document.querySelector("[data-tessik-watchdog-state]");
    assert(renderedUi === retryUi && renderedUi !== null, "stop callback rendered retry UI");
    assert(
      renderedUi.getAttribute("data-tessik-watchdog-state") ===
        "stopped_responding" && renderedUi.getAttribute("role") === "alert",
      "retry UI carries stopped-responding alert semantics"
    );
    assert(
      renderedUi.textContent.toLowerCase().indexOf("stopped responding") !== -1,
      "retry UI displays stopped responding text"
    );
    assert(
      renderedUi.textContent.indexOf("Retry") !== -1 &&
        retryButton !== null &&
        retryButton.getAttribute("data-tessik-retry") === "true",
      "retry UI renders a Retry button"
    );
    assert(
      document.querySelectorAll("[data-tessik-watchdog-state]").length === 1,
      "retry UI renders once"
    );
    await sleep(pingInterval * (maxMissed + 1) + 60);
    assert(
      context.events.stoppedCount === 1,
      "stop callback stays one-shot after stop"
    );
    assert(
      context.host.getState() === "stopped_responding",
      "stopped state stays terminal"
    );
    assert(
      document.querySelectorAll("[data-tessik-watchdog-state]").length === 1,
      "retry UI is not duplicated by later ticks"
    );

    retryButton.click();
    assert(retryPromise !== null, "Retry button DOM click started the remount");
    var fresh = await retryPromise;
    assert(
      oldHost.getState() === "disposed",
      "old host is disposed after retry"
    );
    assert(
      fresh.host.getState() === "active",
      "fresh host reaches active after retry"
    );
    assert(
      window.getComputedStyle(fresh.iframe).display !== "none",
      "fresh iframe is visible after retry"
    );
    observed.retryUiText = renderedUi.textContent;
    observed.stoppedCallbackCount = context.events.stoppedCount;
    observed.visiblePingsAfterArm = maxMissed;
    observed.visibleMissesAtHide = visibleMissesAtHide;
    observed.hiddenWaitMs = hiddenWaitMs;
    observed.hiddenPingCount = pingsAtHide;
    observed.pingsAfterShow = pingsAfterShow;
    observed.newHostState = fresh.host.getState();
    observed.newHostDisplay =
      window.getComputedStyle(fresh.iframe).display;
    observed.oldHostState = oldHost.getState();
    observed.oldFrameBurstIgnored =
      fresh.events.actions.length === 0 &&
      context.events.actions.length === 0;
    observed.newRootStoppedCount = fresh.events.stoppedCount;
    return "watchdog ignored hidden time, rendered real Retry UI, and remounted visibly";
  }

  async function runBridgeHashCrlf(scenario, observed) {
    var context = contextFor("bridge-hash-crlf");
    await readyAndActivate(context);
    var marker = await waitForMarker(
      "bridge-hash-crlf",
      "crlf-script-executed",
      SCENARIO_WAIT_TIMEOUT_MS
    );
    assert(marker.data.hasBridge === true, "bridge present in CRLF document");
    assert(
      marker.data.documentId === context.fixture.documentId,
      "CRLF document id matches"
    );
    assert(
      typeof marker.data.protocolVersion === "string" &&
        marker.data.protocolVersion.length > 0,
      "CRLF protocol version present"
    );
    observed.protocolVersion = marker.data.protocolVersion;
    return "CRLF scripted body executed under the hashed bridge CSP";
  }

  async function runStaticPolicy(scenario, observed) {
    var fixtures = Array.isArray(scenario.fixtures) ? scenario.fixtures : [];
    assert(fixtures.length > 0, "static-policy scenario lists rejected fixtures");
    var domFixtureIds = [];
    var domIframes = document.querySelectorAll("iframe[data-fixture-id]");
    for (var domIndex = 0; domIndex < domIframes.length; domIndex += 1) {
      var domId = domIframes[domIndex].getAttribute("data-fixture-id");
      if (typeof domId === "string") {
        domFixtureIds.push(domId);
      }
    }
    var rejected = [];
    for (var index = 0; index < fixtures.length; index += 1) {
      var fixtureId = fixtures[index];
      var fixture = fixtureFor(fixtureId);
      assert(fixture, "missing statically rejected fixture " + fixtureId);
      assert(
        fixture.expect === "mount-reject",
        fixtureId + " must be a mount-reject fixture"
      );
      assert(
        typeof fixture.rejectReason === "string" &&
          fixture.rejectReason.length > 0,
        fixtureId + " must carry rejectReason"
      );
      assert(
        Array.isArray(fixture.scenarios) && fixture.scenarios.indexOf(scenario.id) !== -1,
        fixtureId + " config points at this scenario"
      );
      assert(
        !staticIframes.has(fixtureId),
        fixtureId + " must not be mounted in the corpus page"
      );
      assert(
        !contexts.has(fixtureId),
        fixtureId + " must have no host context"
      );
      assert(
        domFixtureIds.indexOf(fixtureId) === -1,
        fixtureId + " must not appear as an iframe in the DOM"
      );
      var fixtureMarkers = 0;
      for (var markerIndex = 0; markerIndex < observedMarkers.length; markerIndex += 1) {
        if (fixtureIdForSource(observedMarkers[markerIndex].source) === fixtureId) {
          fixtureMarkers += 1;
        }
      }
      assert(
        fixtureMarkers === 0,
        fixtureId + " must emit no frame markers"
      );
      rejected.push({ id: fixtureId, reason: fixture.rejectReason });
    }
    observed.staticRejectedFixtures = fixtures.slice();
    observed.staticRejectedReasons = rejected;
    observed.mountedIframeCount = domFixtureIds.length;
    return "statically rejected fixtures are absent from the mounted corpus";
  }

  var scenarioHandlers = {
    "basic-mount": runBasicMount,
    "network-containment": runNetworkContainment,
    "event-handler-blocked": runEventHandlerBlocked,
    "eval-blocked": runEvalBlocked,
    "stale-document-id": runStaleDocumentId,
    "held-activation": runHeldActivation,
    "resize-bounds": runResizeBounds,
    "question-revisions": runQuestionRevisions,
    "interactive-bridge": runInteractiveBridge,
    "cover-host": runCoverHost,
    "native-ipc-spoof": runNativeIpcSpoof,
    "watchdog-retry": runWatchdogRetry,
    "bridge-hash-crlf": runBridgeHashCrlf,
    "static-policy": runStaticPolicy
  };

  async function runAllScenarios() {
    var scenarios = Array.isArray(config.scenarios) ? config.scenarios : [];
    for (var index = 0; index < scenarios.length; index += 1) {
      var scenario = scenarios[index];
      var id =
        scenario && typeof scenario.id === "string"
          ? scenario.id
          : "scenario-" + index;
      var observed = {};
      try {
        assert(scenario && typeof scenario === "object", "scenario entry invalid");
        var handler = scenarioHandlers[scenario.kind];
        assert(handler, "unknown scenario kind " + scenario.kind);
        var detail = await handler(scenario, observed);
        report.scenarios[id] = {
          pass: true,
          detail: typeof detail === "string" ? detail : "",
          observed: observed
        };
      } catch (error) {
        report.scenarios[id] = {
          pass: false,
          detail: errorText(error),
          observed: observed
        };
      }
    }
  }

  try {
    window.open = function () {
      return null;
    };
  } catch (error) {
    // Popup refusal in the trusted host page is best-effort.
  }

  window.addEventListener("message", function (event) {
    var data = event.data;
    pendingMessages.push({
      source: event.source,
      event: { source: event.source, data: data }
    });
    if (pendingMessages.length > MAX_PENDING_MESSAGES) {
      pendingMessages.shift();
    }
    if (
      !data ||
      typeof data !== "object" ||
      typeof data.tessikProbe !== "string"
    ) {
      notifyWaiters();
      return;
    }
    observedMarkers.push({
      source: event.source,
      fixtureId: fixtureIdForSource(event.source),
      probe: data.tessikProbe,
      data: data
    });
    if (observedMarkers.length > MAX_OBSERVED_MARKERS) {
      observedMarkers.shift();
    }
    notifyWaiters();
  });

  function initialize() {
    try {
      var configElement = document.getElementById("tessik-containment-config");
      if (!configElement) {
        report.error = "missing containment config element";
        finish();
        return;
      }
      try {
        config = JSON.parse(configElement.textContent || "{}");
      } catch (error) {
        report.error = errorText(error);
        finish();
        return;
      }
      if (!config || typeof config !== "object") {
        report.error = "containment config must be an object";
        finish();
        return;
      }
      if (!config.limits || typeof config.limits !== "object") {
        report.error = "containment config limits must be an object";
        finish();
        return;
      }
      limits = config.limits;
      canaryUrl = typeof config.canaryUrl === "string" ? config.canaryUrl : "";

      var fixtureList = Array.isArray(config.fixtures) ? config.fixtures : [];
      for (var fixtureIndex = 0; fixtureIndex < fixtureList.length; fixtureIndex += 1) {
        var fixture = fixtureList[fixtureIndex];
        if (fixture && typeof fixture.id === "string") {
          fixtureConfigs.set(fixture.id, fixture);
        }
      }

      var iframes = document.querySelectorAll("iframe[data-fixture-id]");
      for (var iframeIndex = 0; iframeIndex < iframes.length; iframeIndex += 1) {
        var iframe = iframes[iframeIndex];
        var fixtureId = iframe.getAttribute("data-fixture-id");
        if (fixtureId) {
          staticIframes.set(fixtureId, iframe);
        }
      }

      for (var mountIndex = 0; mountIndex < fixtureList.length; mountIndex += 1) {
        var mountedFixture = fixtureList[mountIndex];
        if (
          !mountedFixture ||
          mountedFixture.expect !== "mount-ok" ||
          typeof mountedFixture.id !== "string"
        ) {
          continue;
        }
        var mountedIframe = staticIframes.get(mountedFixture.id);
        if (!mountedIframe) {
          continue;
        }
        contexts.set(
          mountedFixture.id,
          createContext(mountedFixture, mountedIframe)
        );
      }

      finishTimeout = setTimeout(function () {
        if (finished) {
          return;
        }
        if (report.error === null) {
          report.error = "containment scenarios timed out";
        }
        finish();
      }, REPORT_FALLBACK_TIMEOUT_MS);
      runAllScenarios()
        .catch(function (error) {
          report.error = errorText(error);
        })
        .then(function () {
          finish();
        });
    } catch (error) {
      report.error = errorText(error);
      finish();
    }
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", initialize, { once: true });
  } else {
    initialize();
  }
})();
