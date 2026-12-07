// Runs the script of the operator page without a browser, for the tests of the crate.
//
// usage: node harness.js PAGE_SCRIPT < scenarios.json
//
// It gives the script a document that holds text and nothing else: an element takes a
// class name, a text and a hidden flag, and setting anything else on it (markup, an
// attribute, a handler) is an error that fails the scenario. Each scenario is a list
// of steps played to a fresh copy of the script, and what the page then shows is
// written to standard output as JSON.
"use strict";
const fs = require("fs");
const vm = require("vm");

const script = fs.readFileSync(process.argv[2], "utf8");
const scenarios = JSON.parse(fs.readFileSync(0, "utf8"));

function element(tag) {
  const node = { tag: tag, className: "", hidden: false, own: "", children: [] };
  const allowed = ["className", "hidden", "textContent"];
  return new Proxy(node, {
    get: function (target, name) {
      switch (name) {
        case "textContent":
          return target.own + target.children.map(function (child) {
            return child.textContent;
          }).join("\n");
        case "firstChild":
          return target.children.length ? target.children[0] : null;
        case "appendChild":
          return function (child) {
            target.children.push(child);
            return child;
          };
        case "insertBefore":
          return function (child, before) {
            const at = before === null ? -1 : target.children.indexOf(before);
            if (at < 0) {
              target.children.push(child);
            } else {
              target.children.splice(at, 0, child);
            }
            return child;
          };
        case "removeChild":
          return function (child) {
            const at = target.children.indexOf(child);
            if (at < 0) {
              throw new Error("removeChild of something that is not a child");
            }
            target.children.splice(at, 1);
            return child;
          };
        default:
          return target[name];
      }
    },
    set: function (target, name, value) {
      if (allowed.indexOf(name) < 0) {
        throw new Error("the script set `" + String(name) + "` on an element");
      }
      if (name === "textContent") {
        target.own = String(value);
        target.children = [];
      } else {
        target[name] = value;
      }
      return true;
    }
  });
}

function play(steps) {
  const clock = { now: Date.parse("2026-01-01T12:00:00Z") };
  const byId = new Map();
  const sources = [];
  let timers = [];

  class PageDate extends Date {
    constructor(...given) {
      if (given.length === 0) {
        super(clock.now);
      } else {
        super(...given);
      }
    }
    static now() {
      return clock.now;
    }
  }

  function EventSource(url) {
    this.url = url;
    this.readyState = 0;
    this.listeners = new Map();
    this.closed = false;
    sources.push(this);
  }
  EventSource.prototype.addEventListener = function (name, listener) {
    this.listeners.set(name, listener);
  };
  EventSource.prototype.close = function () {
    this.closed = true;
    this.readyState = 2;
  };

  const document = {
    title: "",
    createElement: element,
    getElementById: function (id) {
      if (!byId.has(id)) {
        byId.set(id, element("#" + id));
      }
      return byId.get(id);
    }
  };
  const sandbox = {
    document: document,
    EventSource: EventSource,
    Date: PageDate,
    setTimeout: function (run, after) {
      timers.push({ run: run, at: clock.now + after, every: null });
    },
    setInterval: function (run, every) {
      timers.push({ run: run, at: clock.now + every, every: every });
    }
  };
  vm.runInNewContext(script, sandbox, { filename: "page.js" });

  function advance(by) {
    const until = clock.now + by;
    for (;;) {
      timers.sort(function (a, b) {
        return a.at - b.at;
      });
      const next = timers[0];
      if (!next || next.at > until) {
        break;
      }
      clock.now = next.at;
      if (next.every === null) {
        timers.shift();
      } else {
        next.at += next.every;
      }
      next.run();
    }
    clock.now = until;
  }

  steps.forEach(function (step) {
    const source = sources[sources.length - 1];
    switch (step.do) {
      case "open":
        source.readyState = 1;
        source.onopen();
        break;
      case "error":
        source.readyState = step.closed ? 2 : 0;
        source.onerror();
        break;
      case "message":
        source.onmessage({ data: step.data });
        break;
      case "event":
        source.listeners.get(step.name)({ data: step.data });
        break;
      case "advance":
        advance(step.by);
        break;
      default:
        throw new Error("unknown step " + step.do);
    }
  });
  // What is due is drawn.
  advance(100);

  const text = function (id) {
    return document.getElementById(id).textContent;
  };
  const commands = document.getElementById("commands");
  return {
    title: document.title,
    state: text("state"),
    stateClass: document.getElementById("state").className,
    detail: text("state-detail"),
    stopShown: !document.getElementById("stop").hidden,
    stopError: text("stop-error"),
    facts: text("facts"),
    steps: text("steps"),
    source: text("source"),
    noCommands: !document.getElementById("no-commands").hidden,
    commands: commands.children.map(function (article) {
      const header = article.children[0];
      return {
        title: header.children[0].textContent,
        badge: header.children[2].textContent,
        text: article.children[1].textContent,
        rows: article.children[1].children.map(function (item) {
          return item.className || "";
        })
      };
    }),
    sources: sources.length,
    closed: sources.filter(function (source) {
      return source.closed;
    }).length
  };
}

const results = scenarios.map(function (scenario) {
  try {
    return { name: scenario.name, page: play(scenario.steps) };
  } catch (error) {
    return { name: scenario.name, error: String(error && error.stack || error) };
  }
});
process.stdout.write(JSON.stringify(results));
