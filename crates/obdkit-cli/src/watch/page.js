// The operator page of `obdkit watch`. It shows the session log as it is written.
//
// Everything from the log is data. It reaches the page only as the text of a text
// node, after `visible` has written every character that could hide or reorder text
// as an escape. Nothing here builds markup from a string.
"use strict";
(function () {
  var MAX_RUNS = 100;
  var MAX_TEXT = 20000;
  // The characters the command line writes as escapes: control characters, line and
  // paragraph separators, direction marks and overrides, characters of no width.
  var HIDDEN = /[\u0000-\u0009\u000b-\u001f\u007f-\u009f\u061c\u200b-\u200f\u2028-\u202e\u2066-\u206f]/g;

  var model;

  function fresh() {
    return {
      file: null,
      directory: "",
      voltageMin: null,
      voltageMax: null,
      // Keyed by the `run` of the log, which is any text at all: a Map has no key
      // that means something else.
      runs: new Map(),
      order: [],
      lastFinished: null,
      adapter: null,
      procedure: null,
      unreadable: 0,
      tooLong: 0,
      skipped: 0,
      newDay: null
    };
  }

  // Text from the log as it may be shown. A line break stays: reports and errors
  // have several lines.
  function visible(value) {
    if (typeof value !== "string" && typeof value !== "number") {
      return "";
    }
    var text = String(value);
    if (text.length > MAX_TEXT) {
      text = text.slice(0, MAX_TEXT) + " (cut here: " + (text.length - MAX_TEXT) + " more characters)";
    }
    return text.replace(HIDDEN, function (character) {
      return "\\u{" + character.charCodeAt(0).toString(16) + "}";
    });
  }

  function element(tag, className, text) {
    var node = document.createElement(tag);
    if (className) {
      node.className = className;
    }
    if (text !== undefined) {
      node.textContent = text;
    }
    return node;
  }

  function byId(id) {
    return document.getElementById(id);
  }

  function clear(node) {
    while (node.firstChild) {
      node.removeChild(node.firstChild);
    }
  }

  function clock(time) {
    var date = new Date(typeof time === "string" ? time : NaN);
    if (isNaN(date.getTime())) {
      return visible(time);
    }
    return date.toLocaleTimeString([], { hour12: false });
  }

  function seconds(since) {
    return Math.max(0, Math.round((Date.now() - since) / 1000));
  }

  function run(event) {
    var id = event.run;
    var known = model.runs.get(id);
    if (known) {
      return known;
    }
    var article = element("article", "run");
    var header = element("header");
    var title = element("h3", "", "(a command that started before this log)");
    var badge = element("span", "badge running", "RUNNING");
    var when = element("span", "small", clock(event.time));
    header.appendChild(title);
    header.appendChild(when);
    header.appendChild(badge);
    var events = element("ol", "events");
    article.appendChild(header);
    article.appendChild(events);
    var commands = byId("commands");
    commands.insertBefore(article, commands.firstChild);
    known = {
      id: id,
      command: "",
      line: "",
      title: title,
      badge: badge,
      events: events,
      article: article,
      finished: null,
      protocol: null,
      proven: null,
      lastEvent: Date.now()
    };
    // Only the command that started last can be running. One before it that has no
    // end in the log was killed, or its end is still to come.
    model.order.forEach(function (other) {
      var before = model.runs.get(other);
      if (!before.finished) {
        before.badge.className = "badge failed";
        before.badge.textContent = "NO END LOGGED";
      }
    });
    model.runs.set(id, known);
    model.order.push(id);
    if (model.order.length > MAX_RUNS) {
      var oldest = model.runs.get(model.order.shift());
      commands.removeChild(oldest.article);
      model.runs.delete(oldest.id);
    }
    return known;
  }

  function row(target, event, kind, text, className) {
    var item = element("li", className || "");
    item.appendChild(element("span", "when", clock(event.time)));
    item.appendChild(element("span", "kind", kind));
    item.appendChild(element("span", "what", text));
    target.events.appendChild(item);
  }

  function list(value) {
    return Array.isArray(value) ? value : [];
  }

  function requestLine(event) {
    return "`" + visible(event.request) + "` to " + visible(event.to);
  }

  function take(event) {
    if (event === null || typeof event !== "object" || Array.isArray(event) ||
        typeof event.run !== "string") {
      model.unreadable += 1;
      return;
    }
    var target = run(event);
    target.lastEvent = Date.now();
    switch (event.event) {
      case "command-started":
        target.command = visible(event.command);
        target.line = "obdkit " + list(event.arguments).map(visible).join(" ");
        target.title.textContent = target.line;
        if (event.identifiers_shown === true) {
          row(target, event, "identifiers", "Shown in full in this command (--show-identifiers).", "error");
        }
        break;
      case "protocol-selected":
        target.protocol = visible(event.description);
        row(target, event, "protocol", list(event.announcement).map(visible).join("\n"));
        break;
      case "adapter":
        model.adapter = {
          device: visible(event.device),
          firmware: visible(event.firmware),
          serial: visible(event.serial),
          voltage: typeof event.voltage === "number" ? event.voltage : null,
          protocol: visible(event.adapter_protocol),
          time: event.time
        };
        break;
      case "framing-check":
        row(target, event, "framing", visible(event.text),
          event.stage === "passed" ? "passed" : (event.stage === "needed" ? "" : "error"));
        break;
      case "refusal":
        target.proven = event.framing_proven === true;
        row(target, event, "NOT SENT", requestLine(event) + "\n" + visible(event.why), "refusal");
        break;
      case "request":
        target.proven = event.framing_proven === true;
        if (typeof event.error === "string") {
          row(target, event, "FAILED", requestLine(event) + "\n" + visible(event.error), "error");
        } else {
          var answers = list(event.answers).map(function (answer) {
            var from = answer && typeof answer === "object" ? answer : {};
            return "  " + visible(from.from) + ": " + visible(from.message);
          });
          row(target, event, "request", requestLine(event) + "\n" +
            (answers.length ? answers.join("\n") : "  no answer"));
        }
        break;
      case "listen":
      case "raw-session":
      case "raw-exchange":
        row(target, event, visible(event.event), visible(event.text),
          (typeof event.error === "string" || event.stage === "not-entered" ||
           event.confirmed === false || event.in_form === false ||
           event.read_whole === false) ? "error" : "");
        break;
      case "write-gate":
        // The write gate, as the log has it: that a write command started, that it
        // waits for a person at the terminal, and how it ended. The page shows it and
        // has nothing that grants or confirms.
        // Waiting for the person is not a refusal. An outcome that leaves a control
        // unit in a state nobody asked for, or in one nobody knows, is marked like
        // an error.
        row(target, event, "write gate", visible(event.text),
          (event.outcome === "unknown" || event.outcome === "mismatch" ||
           event.outcome === "rejected") ? "error" :
          (event.outcome === "refused" || event.outcome === "not executable") ? "refusal" : "");
        break;
      case "report":
        row(target, event, "report", visible(event.text).replace(/\n+$/, ""));
        break;
      case "command-finished":
        var code = typeof event.exit_code === "number" ? event.exit_code : null;
        target.finished = {
          code: code,
          error: typeof event.error === "string" ? visible(event.error) : "",
          stop: event.stop === true,
          time: event.time
        };
        model.lastFinished = target;
        if (code === 0) {
          target.badge.className = "badge ok";
          target.badge.textContent = "ENDED, EXIT 0";
          row(target, event, "ended", "exit code 0");
        } else {
          target.badge.className = "badge failed";
          target.badge.textContent = (target.finished.stop ? "STOPPED" : "FAILED") + ", EXIT " + visible(code);
          row(target, event, "ended", "exit code " + visible(code) + "\nerror: " + target.finished.error, "error");
        }
        break;
      case "procedure":
        // The record of docs/first-vehicle.md as the command read it. The page shows
        // it and has nothing that changes or resets it.
        model.procedure = {
          time: event.time,
          place: visible(event.place),
          vehicle: typeof event.vehicle_ends_in === "string" ? visible(event.vehicle_ends_in) : "",
          shown: list(event.shown).map(function (shown) {
            var step = shown && typeof shown === "object" ? shown : {};
            return { step: visible(step.step), time: step.time, command: visible(step.command) };
          }),
          next: list(event.next).map(function (next) {
            var step = next && typeof next === "object" ? next : {};
            return visible(step.step) + " (" + visible(step.command) + ")";
          }),
          blocked: typeof event.blocked === "string" ? visible(event.blocked) : "",
          running: typeof event.running === "string" ? visible(event.running) : "",
          error: typeof event.error === "string" ? visible(event.error) : ""
        };
        if (typeof event.text === "string" && event.text !== "") {
          row(target, event, "procedure", visible(event.text),
            event.stage === "refused" || event.stage === "not-written" ? "refusal" : "");
        }
        break;
      default:
        row(target, event, "event", visible(event.event));
    }
  }

  function fact(name, value, note, noteClass) {
    var box = element("div");
    box.appendChild(element("dt", "", name));
    var data = element("dd", "", value);
    if (note) {
      data.appendChild(element("span", "note " + (noteClass || ""), note));
    }
    box.appendChild(data);
    return box;
  }

  function voltageNote(voltage) {
    var min = model.voltageMin;
    var max = model.voltageMax;
    if (voltage === null || min === null || max === null) {
      return ["", ""];
    }
    if (voltage < min) {
      return ["Under " + min.toFixed(1) + " V. On a vehicle this stops the procedure (step 1). " +
        "With nothing on the adapter's plug it reads about 0 V.", "bad"];
    }
    if (voltage > max) {
      return ["Over " + max.toFixed(1) + " V. On a vehicle this stops the procedure (step 1).", "bad"];
    }
    return ["Within " + min.toFixed(1) + " V to " + max.toFixed(1) + " V (step 1). " +
      "The accuracy of the adapter's reading is not known.", "good"];
  }

  function latest() {
    return model.order.length ? model.runs.get(model.order[model.order.length - 1]) : null;
  }

  function summary(live) {
    var state = byId("state");
    var detail = byId("state-detail");
    var stop = byId("stop");
    // The command that started last, which alone can be running, and the one that
    // ended last, whose end is what stands until another command ends.
    var started = latest();
    var running = started && !started.finished ? started : null;
    var ended = model.lastFinished;
    var title = "obdkit watch";
    if (replaced) {
      state.className = "state lost";
      state.textContent = "NOT LIVE: pages opened later took this page's place";
      detail.textContent = "What is below is as it was then. Load this page again to watch here.";
      title = "NOT LIVE - " + title;
    } else if (!live) {
      state.className = "state lost";
      state.textContent = "NOT LIVE: no connection to obdkit watch";
      detail.textContent = "What is below is as it was when the connection ended. " +
        "Start `obdkit watch` again if it is not running. The page tries again every few seconds.";
      title = "NOT LIVE - " + title;
    } else if (running) {
      var quiet = seconds(running.lastEvent);
      state.className = "state running";
      state.textContent = "RUNNING: " + running.line;
      detail.textContent = quiet >= 30
        ? "No event for " + quiet + " s. A command that was killed writes no end to the log."
        : "";
      title = "RUNNING - " + title;
    } else if (!ended) {
      state.className = "state idle";
      state.textContent = "NO COMMAND YET";
      detail.textContent = model.file === null
        ? "There is no session log yet. It appears with the first obdkit command that keeps one."
        : "";
    } else if (ended.finished.code === 0) {
      state.className = "state ok";
      state.textContent = "IDLE: the latest command ended without error";
      detail.textContent = ended.line + ", ended " + clock(ended.finished.time);
    } else {
      state.className = "state failed";
      state.textContent = (ended.finished.stop ? "STOPPED" : "FAILED") + ": the latest command ended with exit code " + visible(ended.finished.code);
      detail.textContent = ended.line + ", ended " + clock(ended.finished.time);
      title = (ended.finished.stop ? "STOPPED" : "FAILED") + " - " + title;
    }
    // A stop stands whatever else is shown, until a later command has ended.
    stop.hidden = !(ended && ended.finished.stop);
    if (!stop.hidden) {
      byId("stop-error").textContent = ended.line + "\nerror: " + ended.finished.error;
      if (title.indexOf("STOPPED") !== 0) {
        title = "STOPPED - " + title;
      }
    }
    var current = started;
    document.title = title;
    byId("no-commands").hidden = model.order.length > 0;

    var facts = byId("facts");
    clear(facts);
    var adapter = model.adapter;
    if (adapter) {
      var note = voltageNote(adapter.voltage);
      facts.appendChild(fact("Adapter", adapter.device, "Read at " + clock(adapter.time) + " by `obdkit adapter`."));
      facts.appendChild(fact("Firmware", adapter.firmware));
      facts.appendChild(fact("Serial number", adapter.serial));
      facts.appendChild(fact("Supply voltage", adapter.voltage === null ? "not read" : adapter.voltage + " V", note[0], note[1]));
    } else {
      facts.appendChild(fact("Adapter", "not read in this log", "`obdkit adapter` reads the identity and the supply voltage. No other command does."));
    }
    if (!current) {
      facts.appendChild(fact("Protocol", "no command yet"));
    } else {
      facts.appendChild(fact("Protocol, latest command", current.protocol || "none selected"));
      var proven = current.proven;
      facts.appendChild(fact("Framing, latest command",
        proven === null ? "no request made" : (proven ? "proven" : "NOT proven"),
        proven === null ? "" : "What the driver held after the latest request of this command. Every command starts without the proof.",
        proven === null ? "" : (proven ? "good" : "warn")));
    }

    var steps = byId("steps");
    clear(steps);
    var record = model.procedure;
    if (!record) {
      steps.appendChild(element("li", "", "No command in this log has read the record of " +
        "the procedure yet. `obdkit procedure` shows it, and puts it in this log."));
    } else if (record.error) {
      steps.appendChild(element("li", "error", "The record could not be read at " +
        clock(record.time) + ": " + record.error));
    } else {
      steps.appendChild(element("li", "", "As the record stood at " + clock(record.time) + ": " +
        (record.place === "vehicle"
          ? "the adapter on a vehicle" + (record.vehicle
            ? ", the one whose identification number ends in " + record.vehicle
            : ", whose identification number has not been read yet")
          : (record.place === "no vehicle"
            ? "the adapter on no vehicle. Commands are not recorded"
            : "where the adapter is is not known. `obdkit adapter` reads it")) + "."));
      if (record.running) {
        steps.appendChild(element("li", "", "Running on the vehicle: " + record.running + "."));
      }
      if (record.blocked) {
        steps.appendChild(element("li", "error", "STOP: " + record.blocked +
          ". Nothing that uses a bus runs until a person resets the record with " +
          "`obdkit procedure-reset` at a terminal."));
      }
      record.shown.forEach(function (shown) {
        steps.appendChild(element("li", "passed", "Step " + shown.step + " shown at " +
          clock(shown.time) + " by " + shown.command + "."));
      });
      if (record.next.length) {
        steps.appendChild(element("li", "", "Next: " + record.next.join("; ") + "."));
      }
    }

    byId("source").textContent = (model.file === null
      ? "No session log yet in " + model.directory + "."
      : "Session log: " + model.file + " in " + model.directory + ".") +
      (model.newDay ? " The log of a new day (UTC) started at " + clock(model.newDay) +
        ". The commands of the day before stay here until the page is loaded again." : "") +
      (model.skipped ? " The log is long: its first " + model.skipped +
        " bytes are not shown." : "") +
      " Lines that could not be read and are not shown: " + model.unreadable + "." +
      (model.tooLong ? " Lines too long to show, a report among them perhaps: " +
        model.tooLong + "." : "");
  }

  var live = false;
  var replaced = false;

  function reset(data) {
    model = fresh();
    clear(byId("commands"));
    var hello = data !== null && typeof data === "object" ? data : {};
    model.file = typeof hello.file === "string" ? visible(hello.file) : null;
    model.directory = visible(hello.directory);
    model.voltageMin = typeof hello.voltage_min === "number" ? hello.voltage_min : null;
    model.voltageMax = typeof hello.voltage_max === "number" ? hello.voltage_max : null;
    model.skipped = typeof hello.skipped_bytes === "number" ? hello.skipped_bytes : 0;
  }

  function parsed(text) {
    try {
      return JSON.parse(text);
    } catch (error) {
      return null;
    }
  }

  reset(null);
  summary(false);
  byId("state").className = "state waiting";
  byId("state").textContent = "Connecting to obdkit watch";
  byId("state-detail").textContent = "";

  // A log that is read from its start arrives as many events at once: the summary is
  // drawn once for them.
  var due = false;
  function refresh() {
    if (!due) {
      due = true;
      setTimeout(function () {
        due = false;
        summary(live);
      }, 50);
    }
  }

  function connect() {
    var source = new EventSource("/events");
    source.onopen = function () {
      live = true;
      refresh();
    };
    source.onerror = function () {
      live = false;
      refresh();
      // A connection that was refused is not tried again by the browser.
      if (source.readyState === 2 && !replaced) {
        setTimeout(connect, 3000);
      }
    };
    source.addEventListener("reset", function (message) {
      live = true;
      reset(parsed(message.data));
      refresh();
    });
    source.addEventListener("newday", function (message) {
      var day = parsed(message.data);
      if (day !== null && typeof day === "object" && typeof day.file === "string") {
        model.file = visible(day.file);
        model.newDay = new Date().toISOString();
      }
      refresh();
    });
    source.addEventListener("unreadable", function (message) {
      var why = parsed(message.data);
      if (why !== null && typeof why === "object" && why.too_long === true) {
        model.tooLong += 1;
      } else {
        model.unreadable += 1;
      }
      refresh();
    });
    source.addEventListener("replaced", function () {
      replaced = true;
      live = false;
      source.close();
      refresh();
    });
    source.onmessage = function (message) {
      live = true;
      take(parsed(message.data));
      refresh();
    };
  }
  connect();
  setInterval(refresh, 1000);
})();
