const get = id => document.getElementById(id);
const sources = [...get("example").content.querySelectorAll("code")].map(code =>
  code.textContent
);
const log = get("log");
const scrub = get("scrub");
const rail = get("rail");
const branches = get("branches");
const ticks = get("ticks");
const tip = get("tip");
const input = get("input");
const run = get("run");
const dialog = get("confirm").closest("dialog");
const number = n => String(n + 1).padStart(2, "0");
const branchName = id => id ? "Fork " + id : "Main";

let worker;
let pending;
// A branch includes its shared ancestors. The log, inspector, command recall
// and range control all use positions on that path, not creation order.
let nodes = [];
let tips = [];
let maxDepth = 0;
let branch;
let turns = [];
let index = 0;
let warning;
let revision;
// An untouched editor can show a checkpoint's suggestion. An empty edit
// must stay empty, even after seeking away from that checkpoint and back.
let draft;
let recallDraft = "";
let recalled = 0;
let seekControl;

function element(tag, name, text) {
  const node = document.createElement(tag);
  if (name) node.className = name;
  if (text !== undefined) node.textContent = text;
  return node;
}

const tokens = new RegExp(
  [
    /(?<comment>\/\/[^\n]*|\/\*[\s\S]*?(?:\*\/|$))/,
    /(?<string>"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|`(?:[^`\\]|\\.)*`)/,
    /(?<keyword>\b(?:let|const|var|function|async|await|return|new|void|throw|if|else|for|while|of|in|class|this|try|catch|typeof)\b|=>)/,
    /(?<number>\b(?:\d+(?:\.\d+)?n?|true|false|null|undefined)\b)/,
    /(?<function>\b[\w$]+(?=\())/,
  ].map(pattern => pattern.source).join("|"),
  "g",
);

// Highlight common tokens, never interpret source as markup. Avoid building
// thousands of syntax nodes for a large paste.
function highlight(source) {
  const code = element("code");
  if (source.length > 8192) {
    code.textContent = source;
    return code;
  }
  let pos = 0;
  for (const match of source.matchAll(tokens)) {
    const name = Object.keys(match.groups).find(key => match.groups[key]);
    code.append(
      source.slice(pos, match.index),
      element("span", name, match[0]),
    );
    pos = match.index + match[0].length;
  }
  code.append(source.slice(pos));
  return code;
}

function buildHistory() {
  turns = [];
  for (let node = tips[branch]; node; node = nodes[node.parent])
    turns.push(node);
  turns.reverse();
  scrub.max = turns.length - 1;
  get("path").textContent = tips.length > 1 ? branchName(branch) : "Checkpoint";
  get("total").textContent = number(turns.length - 1);
  scrub.style.width = `calc(${progress(turns.length - 1)} + 20px)`;
  for (const node of nodes) {
    const active = turns[node.depth] === node;
    node.point.className = active ? "active" : "";
    node.point.disabled = active;
    node.point.ariaHidden = String(active);
    if (node.edge) {
      // Fork connectors overlap the slider thumb at the shared checkpoint.
      // Only let an edge take clicks when both ends are off the active path.
      const offPath = !active && turns[node.depth - 1] !== nodes[node.parent];
      node.edge.classList.toggle("alternate", offPath);
      node.edge.classList.toggle("active", active);
      node.edge.classList.remove("played");
    }
  }
  for (const label of branches.children)
    label.ariaPressed = String(+label.dataset.branch === branch);

  log.replaceChildren();
  turns.forEach(({ source, output }, i) => {
    const turn = element("article");
    const button = element("button", "", number(i));
    button.title = `Restore checkpoint ${number(i)}`;
    turn.onclick = event => {
      if (event.target === button || window.getSelection().isCollapsed) seek(i);
    };
    turn.append(button, highlight(source));
    if (typeof output === "string") {
      // Earlier checkpoints saved one string and did not record its outcome.
      if (output) turn.append(element("pre", "", output));
    } else {
      if (output.log)
        turn.append(element("pre", "", output.log.replace(/\n$/, "")));
      if (output.completion !== null)
        turn.append(element("pre", "", output.completion));
      if (output.diagnostic !== null)
        turn.append(element("pre", "error", output.diagnostic));
    }
    log.append(turn);
  });
}

function progress(i) {
  return `${100 * i / Math.max(1, maxDepth)}%`;
}

// Lay out the tree by depth, visiting each continuation before its forks.
// This keeps nested branches together and their connectors from crossing.
function buildTree(history) {
  nodes = history;
  tips = [];
  maxDepth = 0;
  const edges = get("edges");
  const points = get("points");
  edges.replaceChildren();
  points.replaceChildren();
  branches.replaceChildren();
  ticks.replaceChildren();
  for (const [id, node] of nodes.entries()) {
    node.id = id;
    node.children = [];
    const parent = nodes[node.parent];
    node.depth = parent ? parent.depth + 1 : 0;
    parent?.children.push(node);
    tips[node.branch] = node;
    maxDepth = Math.max(maxDepth, node.depth);
  }
  for (let i = 0; i <= maxDepth; i++) {
    const tick = element("span", "", number(i));
    tick.style.left = progress(i);
    ticks.append(tick);
  }

  function line(d) {
    const edge = document.createElementNS(edges.namespaceURI, "path");
    edge.setAttribute("d", d);
    edges.append(edge);
    return edge;
  }

  const rows = [];
  const stack = [nodes[0]];
  while (stack.length) {
    const node = stack.pop();
    if (rows[node.branch] === undefined) {
      rows[node.branch] = branches.childElementCount;
      const leaf = tips[node.branch];
      const label = element("button", "", branchName(node.branch));
      label.dataset.branch = node.branch;
      label.append(element("code", "", leaf.source.split("\n", 1)[0]));
      label.title = `Go to ${branchName(node.branch)} · ${
        number(leaf.depth)
      }  ${leaf.source}`;
      label.onclick = () => select(leaf, leaf.branch);
      branches.append(label);
      if (leaf.depth < maxDepth) {
        line(`M${leaf.depth} ${rows[node.branch] + .5} H${maxDepth}`).classList
          .add("guide");
      }
    }
    for (let i = node.children.length - 1; i >= 0; i--)
      stack.push(node.children[i]);
  }
  rail.closest("nav").classList.toggle("forked", tips.length > 1);
  edges.setAttribute("viewBox", `0 0 ${Math.max(1, maxDepth)} ${tips.length}`);
  for (const node of nodes) {
    const x = node.depth;
    const y = rows[node.branch] + .5;
    if (x) {
      const from = rows[nodes[node.parent].branch] + .5;
      node.edge = line(
        `M${x - 1} ${from} C${x - .5} ${from} ${x - .5} ${y} ${x} ${y}`,
      );
    }
    // The native range handles the active path, including the shared prefix.
    // Only alternative futures need their own click targets above it.
    const point = element("button");
    point.style.left = progress(x);
    point.style.top = `${100 * y / tips.length}%`;
    point.ariaLabel = `${branchName(node.branch)}, checkpoint ${number(x)}`;
    point.tabIndex = -1;
    for (const target of [point, node.edge]) {
      if (!target) continue;
      target.onclick = () => select(node, node.branch);
      target.onpointermove = () => showTip(node, node.branch);
      target.onpointerleave = () => tip.hidden = true;
    }
    points.append(point);
    node.point = point;
  }
  labelTicks();
}

function labelTicks() {
  const spacing = rail.clientWidth / Math.max(1, maxDepth);
  const stride = Math.ceil((maxDepth >= 99 ? 42 : 34) / spacing);
  rail.style.setProperty("--hit", Math.min(34, spacing) + "px");
  rail.classList.toggle("dense", spacing < 14);
  Array.from(ticks.children).forEach((tick, i) => {
    const remaining = maxDepth - i;
    tick.hidden = remaining > 0 && (i % stride !== 0 || remaining < stride);
  });
}
new ResizeObserver(labelTicks).observe(rail);

function hint(text, alert = false) {
  get("hint").textContent = text;
  get("hint").classList.toggle("warning", alert);
}

function previewString(text) {
  return Array.isArray(text) ? String.fromCharCode(...text) : text;
}

function propertyName(text) {
  const name = previewString(text);
  return /^(?:[$_\p{ID_Start}][$\p{ID_Continue}\u200c\u200d]*|0|[1-9]\d*)$/u
      .test(name)
    ? name
    : JSON.stringify(name);
}

function valueText(item) {
  switch (item.kind) {
    case "string":
      return JSON.stringify(previewString(item.value));
    case "function":
      return "ƒ " + (Array.isArray(item.value)
        ? item.prefix + propertyName(item.value) + "()"
        : item.value);
    case "promise":
      return "Promise";
    case "proxy":
      return "Proxy";
    case "opaque":
      return "Object";
    case "accessor":
      return "[accessor]";
    case "uninitialized":
      return "[uninitialized]";
    case "symbol":
      return "Symbol";
    case "array": {
      const dense = !item.truncated && item.fields.length === item.length
        && item.fields.every((field, i) => field.name === String(i));
      return dense
        ? "[" + item.fields.map(valueText).join(", ") + "]"
        : `Array(${item.length})`;
    }
    case "object": {
      const pairs = item.fields.map(field =>
        propertyName(field.name) + ": " + valueText(field)
      );
      if (item.truncated) pairs.push("…");
      return "{" + pairs.join(", ") + "}";
    }
    default:
      return item.value;
  }
}

function valueNode(item) {
  const value = element("span", "value " + item.kind, valueText(item));
  if (item.kind === "promise") {
    value.append(element("span", "badge " + item.state, item.state));
    if (item.result) value.append(valueNode(item.result));
  }
  return value;
}

// Legacy previews only stored lossy labels. A null key means the full
// name exceeded the identity budget. Neither can identify a binding.
function bindingName(variables, item) {
  if (variables.version !== 2 || item.key === null) return null;
  return previewString(item.key ?? item.name);
}

function showVariables(i) {
  const panel = get("variables");
  const opened = new Set(
    [...panel.querySelectorAll("details[open]")].map(row => row.dataset.key),
  );
  const { variables } = turns[i];
  const previous = turns[i - 1]?.variables;
  panel.replaceChildren();
  get("count").textContent = variables
    ? variables.items.length + (variables.truncated ? "+" : "")
    : "";
  if (!variables) {
    panel.append(
      element(
        "p",
        "empty",
        i === index
          ? "Preview unavailable"
          : "Release to inspect this checkpoint",
      ),
    );
    return;
  }
  if (!variables.items.length)
    panel.append(element("p", "empty", "No global variables yet."));
  for (const item of variables.items) {
    const expandable = item.fields?.length || item.truncated;
    const row = element(expandable ? "details" : "div", "variable");
    const key = bindingName(variables, item);
    if (key !== null) row.dataset.key = JSON.stringify([item.binding, key]);
    const headline = element(expandable ? "summary" : "div", "binding");
    const shadowed = key !== null && item.binding === "global"
      && variables.items.some(v =>
        v.binding !== "global" && bindingName(variables, v) === key
      );
    const label = propertyName(item.name);
    const name = element(
      "span",
      "name",
      shadowed ? "globalThis." + label : label,
    );
    name.title = item.binding + " " + propertyName(key ?? item.name);
    const before = key !== null
      && previous?.items.find(v =>
        v.binding === item.binding && bindingName(previous, v) === key
      );
    if (before && JSON.stringify(item) !== JSON.stringify(before)) {
      row.classList.add("changed");
      name.title += " · Previously " + (before.state || valueText(before));
    }
    headline.append(name, valueNode(item));
    row.append(headline);
    if (expandable) {
      row.open = key !== null && opened.has(row.dataset.key);
      for (const field of item.fields) {
        const property = element("div", "property");
        property.append(
          element("span", "name", propertyName(field.name)),
          valueNode(field),
        );
        row.append(property);
      }
      if (item.truncated)
        row.append(element("p", "empty", "More properties not shown"));
    }
    panel.append(row);
  }
  if (variables.truncated)
    panel.append(element("p", "empty", "More variables not shown"));
}

// Keep the full series visible while moving the dot through its history.
function showMetric(id, i) {
  const values = turns.map(turn => turn[id]);
  const metric = get(id);
  metric.querySelector("strong").textContent = id === "fuel"
    ? values[i].toLocaleString()
    : Math.ceil(values[i] / 1024).toLocaleString() + " KiB";
  const graph = metric.querySelector("svg");
  const low = Math.min(...values);
  const delta = Math.max(...values) - low;
  const points = values.map((v, n) => [
    4 + 152 * n / Math.max(1, values.length - 1),
    delta ? 35 - (v - low) * 29 / delta : 21,
  ]);
  const path = "M" + points.join(" L");
  graph.replaceChildren();
  function draw(tag, attrs) {
    const node = document.createElementNS(graph.namespaceURI, tag);
    for (const [key, value] of Object.entries(attrs))
      node.setAttribute(key, value);
    graph.append(node);
  }
  draw("path", { d: path + " V42 H4 Z", fill: "currentColor", opacity: .08 });
  draw("path", { d: path, "vector-effect": "non-scaling-stroke" });
  draw("circle", {
    cx: points[i][0],
    cy: points[i][1],
    r: 3.5,
    fill: "currentColor",
  });
}

// Scrubbing previews the transcript and saved values immediately. Restore
// the real VM only when the reader releases the slider.
function preview(i, revealOutput = false) {
  scrub.value = i;
  scrub.setAttribute(
    "aria-valuetext",
    `${branchName(branch)}, checkpoint ${i + 1} of ${turns.length}`,
  );
  get("position").textContent = number(i);
  ticks.querySelector(".current")?.classList.remove("current");
  ticks.children[i].classList.add("current");
  for (let n = 0; n < turns.length; n++) {
    const turn = log.children[n];
    turn.classList.toggle("future", n > i);
    turn.firstChild.ariaCurrent = n === i ? "step" : null;
    turns[n].edge?.classList.toggle("played", n <= i);
    turns[n].point.classList.toggle("played", n <= i);
    turns[n].point.classList.toggle("current", n === i);
  }
  showVariables(i);
  showMetric("fuel", i);
  showMetric("memory", i);
  // The first version of the demo did not name work()'s result.
  const demo = sources.every((source, n) =>
    turns[n]?.source === source
    || (n === 2 && turns[n]?.source === "void work().then(console.log);")
  );
  const waiting = demo && i === sources.length - 1;
  const future = i < turns.length - 1;
  const suggestion = turns[i + 1]?.source === "release(2)"
    ? "release(60)"
    : "release(2)";
  input.value = draft ?? (waiting ? suggestion : "");
  recalled = index + 1;
  get("rejections").hidden = turns[i].output?.unhandled !== true;
  if (warning) {
    hint(warning, true);
  } else if (future) {
    hint(
      `Run here to fork from ${number(i)}. ${branchName(branch)} won’t change.`,
    );
  } else if (waiting) {
    hint("Run, then rewind to 03 and try release(60).");
  } else if (tips.length > 1 && turns[i].branch !== turns[i - 1]?.branch) {
    hint("Select a branch name to jump to its latest checkpoint.");
  } else if (demo && i === sources.length) {
    hint("Drag back to 03 to resolve the promise again.");
  } else {
    hint("Enter to run · Shift+Enter for a new line");
  }
  const article = log.children[i];
  if (revealOutput) {
    // The log may fill several screens. Show the outcome instead of just
    // bringing the first part of the new cell into view.
    const output = article.lastElementChild;
    const tallError = output.matches("pre.error")
      && output.clientHeight > log.clientHeight;
    if (tallError) output.scrollIntoView({ block: "start" });
    else log.scrollTop = log.scrollHeight;
  } else {
    // Keep the cursor in context on reload without shifting cells under a click.
    article.scrollIntoView({
      block: pending === "init" && future ? "center" : "nearest",
    });
  }
  turns[i].point.scrollIntoView({ block: "nearest" });
}

function controls() {
  const busy = !!pending;
  const running = pending === "run";
  get("status").textContent = busy
    ? (running ? "Running…" : pending === "stop" ? "Stopping…" : "Loading…")
    : !turns.length
    ? "Unavailable"
    : warning
    ? "Not saved"
    : "Saved locally";
  get("status").classList.toggle("saved", !busy && turns.length && !warning);
  get("status").title = warning || "";
  get("reset").disabled = busy;
  get("back").disabled = busy || !index;
  get("next").disabled = busy || index >= turns.length - 1;
  for (const button of branches.children) button.disabled = busy;
  scrub.disabled = busy || turns.length < 2;
  input.disabled = !turns.length;
  input.readOnly = busy;
  run.disabled = !turns.length || (busy && !running);
  run.querySelector("span").textContent = running ? "Stop" : "Run";
  run.title = running
    ? "Reload the saved timeline and discard unsaved changes"
    : "Run this script (Enter)";
  run.classList.toggle("stop", running);
}

function send(message) {
  pending = message.type;
  controls();
  worker.postMessage(message);
}

function receive(message) {
  if (message.type === "state") {
    const switched = branch !== message.branch;
    const historyChanged = revision !== message.revision;
    ({ branch, warning, revision } = message);
    if (pending !== "seek") {
      if (pending !== "stop") draft = undefined;
      if (pending === "run") nodes.push(message.turn);
      buildTree(message.turns ?? nodes);
    } else {
      // Restoring a legacy checkpoint may have filled in a missing preview.
      nodes[message.index].variables = message.turn.variables;
    }
    if (pending !== "seek" || switched) buildHistory();
    index = nodes[message.index].depth;
    const reopenedTip = (pending === "init" || pending === "stop")
      && index === turns.length - 1;
    preview(index, pending === "run" || reopenedTip);
    if (pending === "stop" && !warning) {
      hint(
        historyChanged
          ? "saved history changed. check the last result before retrying"
          : "Stopped. Restored the saved checkpoint.",
      );
    }
    if (pending === "run" || pending === "stop")
      input.focus({ preventScroll: true });
  } else {
    if (pending === "init" || pending === "stop") turns = [];
    if (turns.length) {
      preview(index);
      hint(message.message, true);
    } else {
      log.textContent = message.message;
      get("rejections").hidden = true;
      get("variables").replaceChildren();
      get("count").textContent = "";
      get("edges").replaceChildren();
      get("points").replaceChildren();
      branches.replaceChildren();
      ticks.replaceChildren();
      rail.closest("nav").classList.remove("forked");
      get("path").textContent = "Checkpoint";
      get("position").textContent = get("total").textContent = "–";
      for (const metric of document.querySelectorAll(".metrics > div")) {
        metric.querySelector("strong").textContent = "–";
        metric.querySelector("svg").replaceChildren();
      }
      hint("reset to retry with a fresh session");
    }
  }
  pending = null;
  controls();
  if (document.activeElement === document.body)
    seekControl?.focus({ preventScroll: true });
  seekControl = null;
}

function start(type, cursor) {
  worker?.terminate();
  worker = new Worker("./worker.js?v=BUILD", { type: "module" });
  worker.onmessage = event => receive(event.data);
  worker.onerror = event => {
    turns = [];
    receive({
      type: "error",
      message: event.message || "could not load the interpreter",
    });
  };
  send({ type, sources, cursor });
}

function seek(i) {
  select(turns[i], branch);
}
function select(node, path) {
  if (pending || !node || (path === branch && node === turns[index])) return;
  tip.hidden = true;
  // Disabling controls during a restore would otherwise break arrow-key scrubbing.
  seekControl = document.activeElement;
  if (path === branch) preview(node.depth);
  send({ type: "seek", index: node.id, branch: path });
}
scrub.oninput = () => preview(scrub.valueAsNumber);
scrub.onchange = () => seek(scrub.valueAsNumber);
get("back").onclick = () => seek(index - 1);
get("next").onclick = () => seek(index + 1);
function confirmDiscard(message, action, discard) {
  get("confirm").textContent = message;
  get("discard").textContent = action;
  dialog.returnValue = "";
  dialog.onclose = () => {
    if (dialog.returnValue === "discard") discard();
  };
  dialog.showModal();
}
get("reset").onclick = () => {
  confirmDiscard(
    "Delete all branches and checkpoints and restart the example?",
    "Delete and reset",
    () => {
      if (turns.length) send({ type: "reset", sources });
      else start("reset");
    },
  );
};

input.form.onsubmit = event => {
  event.preventDefault();
  if (pending === "run") {
    if (warning) {
      confirmDiscard("Stop and lose unsaved checkpoints?", "Stop", () => {
        if (pending === "run") start("stop");
      });
    } else start("stop", { index: turns[index].id, branch, revision });
  } else if (!pending && input.value.trim()) {
    draft = input.value;
    send({ type: "run", source: draft });
  }
};
input.oninput = () => {
  draft = input.value;
  recalled = index + 1;
};
input.onkeydown = event => {
  if (
    event.isComposing || event.shiftKey || event.altKey || event.ctrlKey
    || event.metaKey || pending
  ) return;
  if (event.key === "Enter") {
    event.preventDefault();
    input.form.requestSubmit();
  } else if (event.key === "ArrowUp" || event.key === "ArrowDown") {
    const older = event.key === "ArrowUp";
    const { value, selectionStart, selectionEnd } = input;
    if (
      selectionStart !== selectionEnd
      || (older
        ? value.slice(0, selectionStart).includes("\n")
        : value.slice(selectionEnd).includes("\n"))
    ) return;
    if (recalled > index) {
      if (!older) return;
      recallDraft = value;
    }
    event.preventDefault();
    recalled = Math.max(0, Math.min(index + 1, recalled + (older ? -1 : 1)));
    input.value = recalled > index ? recallDraft : turns[recalled].source;
  }
};

function showView(id) {
  document.body.classList.toggle("inspecting", id === "inspector");
  for (const button of get("views").children) {
    button.ariaPressed = String(button.getAttribute("aria-controls") === id);
  }
  if (id === "console")
    log.children[index]?.scrollIntoView({ block: "nearest" });
}
for (const button of get("views").children) {
  button.onclick = () => showView(button.getAttribute("aria-controls"));
}

get("shortcuts").onclick = () => get("keys").showModal();

function noticeEntries(source) {
  // notices.rs prints each distinct text once, below the titles that share
  // it. Keep the index order and show all texts for each title.
  const [header, ...groups] = source.split(/\n\n={60}\n\n/);
  const [attribution, , choice, index] = header.split("\n\n");
  if (!index) return [element("pre", "", source)];
  const entries = new Map(index.split("\n").map(line => [line.trim(), []]));
  for (const group of groups) {
    const end = group.indexOf("\n\n");
    if (end < 1) return [element("pre", "", source)];
    const text = group.slice(end + 2);
    for (const title of group.slice(0, end).split("\n")) {
      if (!entries.has(title)) return [element("pre", "", source)];
      entries.get(title).push(text);
    }
  }

  // Put the project's copyright on its own row above the dependencies.
  const [project, copyright] = attribution.split("\n");
  const items = [];
  for (const [title, texts] of entries) {
    const parts = title.split(" — ");
    const spdx = parts.pop();
    const name = parts.join(" — ");
    if (!name || !spdx || !texts.length) return [element("pre", "", source)];
    const row = element("details");
    items.push(row);
    const summary = element("summary", "", name);
    if (name === project) {
      row.className = "project";
      summary.append(element("small", "", copyright));
      items.push(element("p", "", choice));
    }
    summary.append(element("span", "", spdx));
    row.append(summary, element("pre", "", texts.join("\n\n")));
  }
  return items;
}

function caseList(profile, label, cases, explanation) {
  if (!cases.length) return element("p", "", label);
  const details = element("details");
  const summary = element("summary", "", label);
  if (explanation || ["CONFLICT", "EXCEPTION"].includes(cases[0].verdict)) {
    summary.append(" ", element("span", "why", "Why?"));
  }
  summary.ariaLabel = profile + ": " + summary.textContent;
  details.append(summary);
  // A proposal inventory can contain thousands of cases.
  details.ontoggle = () => {
    if (!details.open || summary.nextSibling) return;
    if (explanation) details.append(element("p", "explanation", explanation));
    const list = element("ul");
    // Strict and sloppy variants often share the same review note.
    const groups = new Map();
    for (const { id, verdict, reason } of cases) {
      let heading = reason;
      if (verdict === "IMPLEMENTATION_DETAIL") {
        heading = reason === "pass" ? "Matched" : "Did not match";
      }
      let entry = groups.get(heading);
      if (!entry) {
        entry = element("li");
        if (heading) {
          entry.append(element("p", "", heading));
          groups.set(heading, entry);
        }
        list.append(entry);
      }
      entry.append(element("code", "", id));
    }
    details.append(list);
  };
  return details;
}

function showScores(content, source) {
  const report = JSON.parse(source);
  if (report === null) {
    content.textContent =
      "This build has no conformance results. Build with mise run web-with-conformance to include them.";
    return;
  }
  const { profiles, started, commit, cachedShards } = report;
  const count = profiles.filter(p => p.strict).length;
  const date = new Date(started).toISOString().slice(0, 10);
  get("strict-count").textContent =
    `${count} of ${profiles.length} profiles passed strict grading`;
  const revision = get("tested-revision");
  revision.textContent = `Native test report · ${date} UTC`;
  if (cachedShards)
    revision.append(
      ` · ${cachedShards} cached shard${cachedShards === 1 ? "" : "s"}`,
    );
  if (commit) {
    const hash = element("code", "", commit.slice(0, 8));
    hash.title = commit;
    revision.append(" · ", hash);
  }

  const percent = new Intl.NumberFormat("en-US", {
    style: "percent",
    maximumFractionDigits: 5,
  });
  const ratio = score =>
    `${score.passed.toLocaleString("en-US")} / ${
      score.total.toLocaleString("en-US")
    }`;
  const categories = {
    CONFLICT: "Conflicting requirements",
    EXCEPTION: "Accepted gaps",
    XFAIL: "Known bugs",
    FAIL: "Unexpected failures",
    ERROR: "Runner errors",
    XPASS: "Unexpected passes (review baseline)",
  };
  const totals = { CONFLICT: 0, EXCEPTION: 0, XFAIL: 0, INVALID_TEST: 0 };
  // Put failing grades first, then profiles with reviewed misses.
  const rank = p => !p.strict ? 0 : p.required.cases.length ? 1 : 2;
  profiles.sort((a, b) => rank(a) - rank(b));
  const rows = [];
  for (
    const {
      title,
      source,
      required,
      strict,
      staging,
      proposals,
      excluded,
      replays,
    } of profiles
  ) {
    const row = element("tr");
    const name = element("th");
    name.scope = "row";
    const link = element("a", "", title);
    if (!source.startsWith("https://github.com/")) throw new Error();
    link.href = source;
    link.target = "_blank";
    link.rel = "noopener";
    name.append(link);
    // Rounding must not turn a single miss in a large profile into a perfect score.
    const rate = percent.format(required.passed / required.total);
    const missed = required.passed !== required.total;
    row.append(
      name,
      element("td", "", ratio(required)),
      element(
        "td",
        missed ? "missed" : "",
        missed && rate === "100%" ? "<100%" : rate,
      ),
      element("td", strict ? "passed" : "error", strict ? "Passed" : "Failed"),
    );
    rows.push(row);

    const notes = element("td");
    notes.colSpan = 4;
    if (replays > 1) {
      notes.append(
        element(
          "p",
          "",
          `Each assertion passed ${replays} runs and counts once.`,
        ),
      );
    }
    for (const [verdict, label] of Object.entries(categories)) {
      const cases = required.cases.filter(c => c.verdict === verdict);
      if (!cases.length) continue;
      if (verdict in totals) totals[verdict] += cases.length;
      notes.append(caseList(title, `${label} · ${cases.length}`, cases));
    }
    if (excluded.total) {
      const invalid = excluded.cases.filter(c => c.verdict === "INVALID_TEST");
      const ungraded = excluded.cases.filter(c =>
        c.verdict === "IMPLEMENTATION_DETAIL"
      );
      const failed = excluded.cases.filter(c =>
        c.verdict === "FAIL" || c.verdict === "ERROR"
      );
      if (invalid.length) {
        totals.INVALID_TEST += invalid.length;
        notes.append(
          caseList(
            title,
            `Invalid tests · ${invalid.length} excluded from the raw rate`,
            invalid,
            "Upstream has merged fixes for these tests. jillclimb still runs each pinned version and checks that the result matches the reviewed exception.",
          ),
        );
      }
      if (ungraded.length) {
        notes.append(
          caseList(
            title,
            `Engine-specific error text · ${ungraded.length} ungraded`,
            ungraded,
            "These tests compare the wording of error messages. jillclimb writes its own messages, so neither a match nor a mismatch counts toward the score.",
          ),
        );
      }
      if (failed.length)
        notes.append(
          caseList(
            title,
            `Incomplete checks · ${failed.length} failed`,
            failed,
          ),
        );
    }
    if (staging?.total) {
      const cases = staging.cases.map(({ id, verdict, reason }) => ({
        id,
        verdict,
        reason: reason ? `${verdict} · ${reason}` : verdict,
      }));
      notes.append(
        caseList(
          title,
          `Test262 staging · ${
            ratio(staging)
          } passed · excluded from the raw rate`,
          cases,
          "Staging cases can fail strict grading. This group also includes unfinished proposals in staging. A proposal miss alone does not affect the grade.",
        ),
      );
    }
    if (proposals.total) {
      const misses = proposals.cases.length.toLocaleString("en-US");
      notes.append(
        caseList(
          title,
          `Unfinished proposals (before Stage 4) · ${
            ratio(proposals)
          } passed · ${misses} missed (not graded)`,
          proposals.cases,
        ),
      );
    }
    if (notes.childElementCount) {
      const details = element("tr", "cases");
      details.append(notes);
      rows.push(details);
    }
  }
  get("conflicts").textContent = totals.CONFLICT;
  get("gaps").textContent = totals.EXCEPTION;
  get("todos").textContent = totals.XFAIL;
  get("invalid-tests").textContent = totals.INVALID_TEST;
  get("profiles").replaceChildren(...rows);
}

function reportDialog(linkId, id, render) {
  const link = get(linkId);
  const modal = get(id);
  const content = get(id + "-text");
  const status = modal.querySelector("[role=\"status\"]");
  const file = modal.querySelector("a[download]")?.href;
  if (!modal.showModal) {
    if (file) link.href = file;
    else link.hidden = true;
    return;
  }

  let loading = false;
  async function show() {
    modal.showModal();
    if (!render || !content.hidden || loading) return;
    loading = true;
    status.textContent = `Loading ${link.textContent}…`;
    try {
      const response = await fetch(file);
      // A static site may return its HTML entry point for a missing file.
      if (
        !response.ok
        || response.headers.get("Content-Type")?.startsWith("text/html")
      ) throw new Error();
      const body = await response.text();
      if (!body.trim()) throw new Error();
      render(content, body);
      content.hidden = false;
      status.textContent = "";
    } catch {
      status.textContent =
        `could not load ${link.textContent}. reopen this dialog to retry`;
    } finally {
      loading = false;
    }
  }

  link.onclick = event => {
    if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey)
      return;
    event.preventDefault();
    if (link.hash) history.pushState({ report: id }, "", link.hash);
    show();
  };
  if (link.hash) {
    function sync() {
      if (location.hash === link.hash) show();
      else modal.close();
    }
    // A queued close event from Back can arrive after Forward reopens the dialog.
    // Only the Close button and Escape should change history.
    modal.onsubmit = modal.oncancel = () => {
      if (location.hash !== link.hash) return;
      // Closing a direct link should keep the visitor on the demo page.
      if (history.state?.report === id) history.back();
      else
        history.replaceState(
          history.state,
          "",
          location.pathname + location.search,
        );
    };
    window.addEventListener("hashchange", sync);
    sync();
  }
}

// Reuse the column headings as labels when narrow screens stack the rows.
for (const table of get("engines").querySelectorAll("table")) {
  const headings = table.tHead.rows[0].cells;
  for (const cell of table.querySelectorAll("td")) {
    cell.dataset.label = headings[cell.cellIndex].textContent;
  }
}
for (const view of get("compare-views").children) {
  view.onclick = () => {
    for (const button of get("compare-views").children) {
      button.ariaPressed = String(button === view);
      get(button.getAttribute("aria-controls")).hidden = button !== view;
    }
  };
}

reportDialog("compare-link", "engines");
reportDialog("conformance-link", "scores", showScores);
reportDialog(
  "licenses",
  "notices",
  (content, source) => content.replaceChildren(...noticeEntries(source)),
);

function showTip(node, path) {
  const name = tips.length > 1 ? branchName(path) + " · " : "";
  tip.textContent = name + number(node.depth) + "  "
    + node.source.split("\n", 1)[0];
  tip.hidden = false;
  const half = tip.offsetWidth / 2;
  const center = rail.offsetLeft + node.point.offsetLeft;
  tip.style.left =
    Math.min(tip.parentElement.clientWidth - half, Math.max(half, center))
    + "px";
}
scrub.onpointermove = event => {
  if (scrub.disabled || event.buttons) return;
  const rect = rail.getBoundingClientRect();
  const i = Math.round((event.clientX - rect.left) / rect.width * maxDepth);
  showTip(turns[Math.max(0, Math.min(i, turns.length - 1))], branch);
};
scrub.onpointerleave = scrub.onpointerdown = () => tip.hidden = true;

function theme(dark) {
  document.documentElement.classList.toggle("dark", dark);
  get("theme").ariaLabel = get("theme").title = dark
    ? "Switch to light mode"
    : "Switch to dark mode";
}
const systemTheme = matchMedia("(prefers-color-scheme: dark)");
let savedTheme;
try {
  savedTheme = localStorage.getItem("jillclimb.theme");
} catch {}
if (savedTheme === "light" || savedTheme === "dark") {
  theme(savedTheme === "dark");
} else {
  theme(systemTheme.matches);
  systemTheme.onchange = event => theme(event.matches);
}
get("theme").onclick = () => {
  systemTheme.onchange = null;
  const dark = !document.documentElement.classList.contains("dark");
  theme(dark);
  try {
    localStorage.setItem("jillclimb.theme", dark ? "dark" : "light");
  } catch {}
};

start("init");
