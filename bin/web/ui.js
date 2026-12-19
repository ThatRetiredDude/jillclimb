import { atlas } from "./atlas.js?v=BUILD";
import { windowVersion } from "./checkpoint.js?v=BUILD";
import { drawWindow } from "./dom.js?v=BUILD";

const get = id => document.getElementById(id);
const sources = [...get("example").content.querySelectorAll("code")].map(code =>
  code.textContent
);
const demos = {
  climb: sources[1],
  atlas,
  postcard: get("postcard").textContent,
};
const log = get("log");
const stage = get("stage");
// Keep guest IDs, selectors, and form labels separate from the REPL.
const shadow = stage.attachShadow({ mode: "open" });
for (const href of [
  "./window.css?v=BUILD",
  "./landscape.css?v=BUILD",
  "./atlas.css?v=BUILD",
]) {
  const sheet = document.createElement("link");
  sheet.rel = "stylesheet";
  sheet.href = href;
  shadow.append(sheet);
}
const mount = document.createElement("div");
shadow.append(mount);
const branchToggle = get("branch-toggle");
const timeline = get("timeline");
const scrub = get("scrub");
const rail = get("rail");
const branches = get("branches");
const ticks = get("ticks");
const tip = get("tip");
const input = get("input");
const edit = get("edit-jsx");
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
let recallDraft = "";
let recalled = 0;
let seekControl;
let windowTurn;
let afterEdit;
const repeats = [];
const textField =
  "textarea, input:not([type]), input[type=text], input[type=search], input[type=number]";

function element(tag, name, text) {
  const node = document.createElement(tag);
  if (name) node.className = name;
  if (text !== undefined) node.textContent = text;
  return node;
}

function showWindow(i) {
  // The slider previews a checkpoint before restoring its callbacks.
  mount.inert = i !== index;
  try {
    const view = drawWindow(turns[i].view ?? "null", (source, target) => {
      if (i === index && mount.contains(target)) runWindow(source, target);
    });
    mount.replaceChildren(
      view
        ?? element(
          "span",
          "empty",
          "Try <h1>Hello</h1> in the console or open Window API for an example.",
        ),
    );
  } catch {
    mount.replaceChildren(
      element("span", "error", "cannot display this window · check Window API"),
    );
  }
}

function runWindow(source, target, fresh = false) {
  const control = target.closest("button, [data-window-action]") ?? target;
  if (pending) {
    if (
      pending === "run" && control === windowTurn
      && control.matches("button[data-window-instance]")
    ) repeats.push(target);
    return;
  }
  windowTurn = control;
  if (control.matches(textField) && source.startsWith("ui.click(")) {
    // Clicking to move the caret can also run an ancestor's handler. Keep
    // the draft until blur unless the handler replaces the field or value.
    const { value, defaultValue, selectionStart, selectionEnd } = control;
    afterEdit = () => {
      const next = mounted(control);
      if (!next || next.type !== control.type) return;
      next.focus({ preventScroll: true });
      if (next.defaultValue !== defaultValue) return;
      if (value !== defaultValue) {
        next.value = value;
        // Programmatic edits don't trigger a native change on blur.
        next.onblur = () => {
          if (!pending && next.value !== next.defaultValue)
            next.dispatchEvent(new Event("change"));
        };
      }
      if (selectionStart !== null)
        next.setSelectionRange(selectionStart, selectionEnd);
    };
  }
  // A textarea's textContent is its previous value, not the field name.
  const label = control.ariaLabel || (control.onchange
    ? control.labels?.[0]?.innerText || control.placeholder || control.localName
    : control.textContent);
  const action = mount.contains(control)
    ? label.replace(/\s+/g, " ").trim().slice(0, 100)
    : undefined;
  send({ type: "run", source, action, fresh });
}

// A commit can move a keyed control or replace it with an identical one.
// Never resolve a new renderer's controls by action index or button text.
function mounted(control) {
  if (control.isConnected) return control;
  const { windowInstance, windowAction } = control.dataset;
  if (windowInstance)
    return mount.querySelector(`[data-window-instance="${windowInstance}"]`);
  if (windowAction !== undefined) {
    const old = mount.querySelector(`[data-window-action="${windowAction}"]`);
    if (old?.isEqualNode(control)) return old;
  }
}

// A press on a child must still reach that child, not just its button.
// Resolve the target after the redraw so we use the current handler.
function activate(control, target) {
  const next = mounted(target);
  if (!control.contains(next)) return;
  if (next instanceof HTMLElement) next.click();
  else next.dispatchEvent(new MouseEvent("click", { bubbles: true }));
}

// Blur normally commits on mousedown. That can replace the target before
// mouseup, or turn the Run submitter into Stop during the very same click.
function finishEdit(event) {
  const field = shadow.activeElement;
  if (
    pending || event.button !== 0 || !field?.onchange
    || !field.matches(textField)
    || field.value === field.defaultValue
  ) return;
  const target = event.composedPath()[0];
  let control = target.closest("button, label, [data-window-action]");
  if (control?.localName === "label") control = control.control ?? control;
  if (!control || control === field || control.matches(":disabled")) return;
  event.preventDefault();
  if (event.type === "click") {
    event.stopPropagation();
    // The console is rebuilt too. Its checkpoint still belongs to the
    // original path if this edit forks a new one.
    if (log.contains(control)) {
      const path = branch;
      const turn = turns[Number(control.textContent) - 1];
      afterEdit = () => select(turn, path);
    } else {
      const hit = target.closest("[data-window-instance]");
      afterEdit = () => {
        const next = mounted(control);
        if (!next?.getClientRects().length || next.matches(":disabled")) return;
        next.focus({ preventScroll: true });
        activate(next, control.contains(hit) ? hit : control);
      };
    }
    field.dispatchEvent(new Event("change"));
  }
}
document.addEventListener("mousedown", finishEdit, true);
document.addEventListener("click", finishEdit, true);
mount.addEventListener("focusout", ({ target, relatedTarget }) => {
  // Tab's destination is in the tree about to be replaced.
  if (
    target === windowTurn && target.matches(textField)
    && mount.contains(relatedTarget) && !afterEdit
  )
    afterEdit = () => mounted(relatedTarget)?.focus();
});

get("window-toggle").onclick = event => {
  stage.hidden = !stage.hidden;
  event.currentTarget.setAttribute("aria-expanded", String(!stage.hidden));
};
get("blank").onclick = () => {
  // Start from the common root. Running the first edit forks the timeline.
  if (stage.hidden) get("window-toggle").click();
  showView("console");
  seek(0);
  input.focus({ preventScroll: true });
};

function splitter(handle, name) {
  const workspace = handle.closest("main");
  const width = handle.ariaOrientation === "vertical";
  const initial = handle.ariaValueNow;
  const key = "jillclimb." + name;
  const property = "--" + name;
  const arrows = width
    ? { ArrowLeft: 24, ArrowRight: -24 }
    : { ArrowUp: -5, ArrowDown: 5 };
  let preferred;
  try {
    const saved = Number(localStorage.getItem(key));
    if (saved > 0) preferred = saved;
  } catch {}

  function resize(size) {
    if (Number.isFinite(size)) {
      const value = Math.min(
        Number(handle.ariaValueMax),
        Math.max(Number(handle.ariaValueMin), Math.round(size)),
      );
      handle.ariaValueNow = String(value);
      workspace.style.setProperty(property, value + (width ? "px" : "%"));
    } else {
      workspace.style.removeProperty(property);
      handle.ariaValueNow = width
        ? String(handle.parentElement.offsetWidth)
        : initial;
    }
  }
  function save() {
    preferred = parseFloat(workspace.style.getPropertyValue(property));
    try {
      if (preferred) localStorage.setItem(key, String(preferred));
      else localStorage.removeItem(key);
    } catch {}
  }
  if (width) {
    // Preserve the preferred width across narrow viewports, but leave
    // enough room for the console toolbar and editor on this screen.
    new ResizeObserver(() => {
      if (!handle.offsetWidth) return;
      handle.ariaValueMax = String(workspace.clientWidth - 340);
      resize(preferred);
    }).observe(workspace);
  } else resize(preferred);

  handle.onpointerdown = event => {
    if (event.button === 0) handle.setPointerCapture(event.pointerId);
  };
  handle.onpointermove = event => {
    if (!handle.hasPointerCapture(event.pointerId)) return;
    const rect = workspace.getBoundingClientRect();
    resize(
      width
        ? rect.right - event.clientX
        : 100 * (event.clientY - rect.top) / rect.height,
    );
  };
  handle.onlostpointercapture = save;
  handle.ondblclick = () => {
    resize();
    save();
  };
  handle.onkeydown = event => {
    const step = arrows[event.key];
    if (!step) return;
    event.preventDefault();
    resize(Number(handle.ariaValueNow) + step);
    save();
  };
}
splitter(get("split"), "window-height");
splitter(get("inspector-split"), "inspector-width");

function lastJSX(turn) {
  while (turn && !turn.jsx) turn = nodes[turn.parent];
  return turn;
}

// Keep clicks and form edits after the demo. Prefer this branch's version,
// then the most recently updated branch that still runs the same JSX.
function demoTip(source) {
  let latest;
  for (const tip of tips) {
    if (lastJSX(tip)?.source !== source) continue;
    if (tip.branch === branch) return tip;
    if (!latest || tip.id > latest.id) latest = tip;
  }
  return latest;
}

get("demo-toggle").onclick = () => {
  const chooser = get("demos");
  for (const button of chooser.querySelectorAll("button[value]")) {
    const source = demos[button.value];
    const tip = demoTip(source);
    button.querySelector("small").textContent = tip
      ? `Resume\n${branchName(tip.branch)} · ${number(tip.depth)}`
      : "Run";
    button.onclick = () => {
      chooser.close();
      if (stage.hidden) get("window-toggle").click();
      showView("console");
      stage.scrollTop = 0;
      if (tip) select(tip, tip.branch);
      else runWindow(source, button, turns[0].source === sources[0]);
    };
  }
  chooser.showModal();
};

get("window-help").onclick = () => get("window-api").showModal();
get("try-postcard").onclick = event => {
  get("window-api").close();
  if (stage.hidden) get("window-toggle").click();
  runWindow(demos.postcard, event.currentTarget);
};

const tokens = new RegExp(
  [
    /(?<comment>\/\/[^\n]*|\/\*[\s\S]*?(?:\*\/|$))/,
    /(?<string>"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|`(?:[^`\\]|\\.)*`)/,
    /(?<keyword>\b(?:let|const|var|function|async|await|return|new|void|throw|if|else|for|while|of|in|class|this|try|catch|typeof)\b|=>)/,
    /(?<tag><\/?[a-zA-Z_$][\w$.-]*(?=[\s/>]))/,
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

function turnLabel(turn) {
  if (!turn.action) return turn.source.split("\n", 1)[0];
  return (turn.source.startsWith("ui.change(") ? "Change" : "Click") + " “"
    + turn.action + "”";
}

function buildHistory() {
  turns = [];
  for (let node = tips[branch]; node; node = nodes[node.parent])
    turns.push(node);
  turns.reverse();
  scrub.max = turns.length - 1;
  get("path").textContent = branchName(branch);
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
  turns.forEach(({ source, output, action }, i) => {
    const turn = element("article");
    const button = element("button", "", number(i));
    button.title = `Restore checkpoint ${number(i)}`;
    turn.onclick = event => {
      if (event.target === button || window.getSelection().isCollapsed) seek(i);
    };
    const code = highlight(source);
    if (action)
      code.append(element("span", "comment", "  // " + turnLabel(turns[i])));
    turn.append(button, code);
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
      label.append(element("code", "", leaf.action || turnLabel(leaf)));
      label.title = `Go to ${branchName(node.branch)} · ${
        number(leaf.depth)
      }  ${leaf.action ? turnLabel(leaf) : leaf.source}`;
      label.onclick = () => chooseBranch(leaf);
      label.onfocus = label.onpointerenter = () => showTip(leaf, leaf.branch);
      label.onblur = label.onpointerleave = showCurrentTip;
      branches.append(label);
      if (leaf.depth < maxDepth) {
        line(`M${leaf.depth} ${rows[node.branch] + .5} H${maxDepth}`).classList
          .add("guide");
      }
    }
    for (let i = node.children.length - 1; i >= 0; i--)
      stack.push(node.children[i]);
  }
  timeline.classList.toggle("forked", tips.length > 1);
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
      target.onclick = () => chooseBranch(node);
      target.onpointermove = () => showTip(node, node.branch);
      target.onpointerleave = showCurrentTip;
    }
    points.append(point);
    node.point = point;
  }
  labelTicks();
}

function labelTicks() {
  if (!timeline.matches(":popover-open")) return;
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

function positionTimeline() {
  const { left, bottom } = branchToggle.getBoundingClientRect();
  timeline.style.setProperty("--left", left + window.scrollX + "px");
  timeline.style.top = bottom + window.scrollY + "px";
}
window.addEventListener("resize", () => {
  if (timeline.matches(":popover-open")) positionTimeline();
});
timeline.onbeforetoggle = event => {
  const opening = event.newState === "open";
  branchToggle.setAttribute("aria-expanded", String(opening));
  if (opening) positionTimeline();
  else if (!pending && scrub.valueAsNumber !== index) preview(index);
};
timeline.ontoggle = () => {
  if (!timeline.matches(":popover-open")) return;
  labelTicks();
  showCurrentTip();
  turns[index].point.scrollIntoView({ block: "nearest" });
  (scrub.disabled ? branchToggle : scrub).focus({ preventScroll: true });
};
timeline.addEventListener("focusout", ({ relatedTarget }) => {
  if (
    relatedTarget && relatedTarget !== branchToggle
    && !timeline.contains(relatedTarget)
    && timeline.matches(":popover-open")
  ) timeline.hidePopover();
});

// Choosing a branch dismisses the menu. Scrubbing keeps it open so the
// slider can step through consecutive checkpoints.
function chooseBranch(node) {
  if (pending) return;
  timeline.hidePopover();
  branchToggle.focus({ preventScroll: true });
  select(node, node.branch);
}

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
  const current = `${branchName(branch)}, checkpoint ${
    i + 1
  } of ${turns.length}`;
  scrub.setAttribute("aria-valuetext", current);
  branchToggle.ariaLabel = "Branches: " + current;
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
  showWindow(i);
  showVariables(i);
  showMetric("fuel", i);
  showMetric("memory", i);
  const blank = turns[0].source === sources[0];
  get("blank").hidden = !blank || i === 0;
  const future = i < turns.length - 1;
  recalled = index + 1;
  get("rejections").hidden = turns[i].output?.unhandled !== true;
  if (warning) {
    hint(warning, true);
  } else if (blank && i === 0) {
    hint(
      "Run your own code here to start a new branch. The example stays on Main.",
    );
  } else if (
    blank && turns[i].windowVersion !== windowVersion && lastJSX(turns[i])
  ) {
    hint(
      "For updated interactions, choose Edit JSX → Start blank → Run. This branch stays intact.",
    );
  } else if (future) {
    hint(
      `Run here to fork from ${number(i)}. ${branchName(branch)} won’t change.`,
    );
  } else if (turns[i].source === demos.climb) {
    hint(
      "Climb, rewind one step, then descend to create a branch. Press ↑ in the editor to edit the example.",
    );
  } else if (lastJSX(turns[i])?.source === atlas) {
    hint(
      "Atlas arrows revisit places. Checkpoint arrows rewind everything, including pins and notes.",
    );
  } else if (tips.length > 1 && turns[i].branch !== turns[i - 1]?.branch) {
    hint("In Branches, select a name to jump to its latest checkpoint.");
  } else {
    hint("Enter to run · Shift+Enter for a new line");
  }
  const article = log.children[i];
  if (turns[i].jsx && !article.querySelector("pre")) {
    // Start at the component definition, not its closing tags.
    article.scrollIntoView({ block: "start" });
  } else if (revealOutput) {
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
  if (timeline.matches(":popover-open")) {
    showCurrentTip();
    turns[i].point.scrollIntoView({ block: "nearest" });
  }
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
  get("blank").disabled = busy;
  get("demo-toggle").disabled = busy || !turns.length;
  get("try-postcard").disabled = busy || !turns.length;
  edit.hidden = !lastJSX(turns[index]);
  edit.disabled = busy || !!input.value;
  // Keep just the pressed button live. Multiple presses can arrive before
  // its first checkpoint is saved. The next preview replaces this tree.
  const repeatable = running
    && windowTurn?.matches("button[data-window-instance]");
  stage.inert = busy && !repeatable;
  if (repeatable) {
    for (let node = windowTurn; node !== mount; node = node.parentElement)
      for (const sibling of node.parentElement.children)
        if (sibling !== node) sibling.inert = true;
  }
  get("back").disabled = busy || !turns.length || !index;
  get("next").disabled = busy || index >= turns.length - 1;
  branchToggle.disabled = !turns.length;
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
      if (pending === "reset" || (pending === "run" && !windowTurn))
        input.value = "";
      if (pending === "run") nodes.push(message.turn);
      buildTree(message.turns ?? nodes);
    } else {
      // Restoring a legacy checkpoint may have filled in a missing preview.
      nodes[message.index].variables = message.turn.variables;
      nodes[message.index].view = message.turn.view;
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
    if (!windowTurn && (pending === "run" || pending === "stop"))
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
      mount.replaceChildren();
      get("blank").hidden = true;
      get("count").textContent = "";
      get("edges").replaceChildren();
      get("points").replaceChildren();
      branches.replaceChildren();
      ticks.replaceChildren();
      if (timeline.matches(":popover-open")) timeline.hidePopover();
      timeline.classList.remove("forked");
      branchToggle.removeAttribute("aria-label");
      get("path").textContent = "Main";
      get("position").textContent = get("total").textContent = "–";
      for (const metric of document.querySelectorAll(".metrics > div")) {
        metric.querySelector("strong").textContent = "–";
        metric.querySelector("svg").replaceChildren();
      }
      hint("reset to retry with a fresh session");
    }
  }
  const committed = pending === "run" && message.type === "state"
    && !message.turn.output.diagnostic;
  const follow = committed && afterEdit;
  const repeat = committed && repeats.length && mounted(windowTurn);
  // Don't turn a double click into an activation of a changed or
  // remounted button, or let queued clicks survive Stop or a failed turn.
  if (
    !repeat || !repeat.isEqualNode(windowTurn)
    || !repeat.getClientRects().length
    || repeat.matches(":disabled")
  ) repeats.length = 0;
  afterEdit = null;
  pending = null;
  controls();
  if (windowTurn) {
    // A text change on blur must let focus leave the editor.
    if (
      !follow && !timeline.matches(":popover-open")
      && (!windowTurn.matches(textField)
        || message.turn?.source.startsWith("ui.click("))
    ) {
      const control =
        windowTurn.matches("[data-window-action], [data-window-instance]")
          ? mounted(windowTurn)
          : stage;
      (control ?? stage).focus({ preventScroll: true });
    }
    windowTurn = null;
  }
  if (document.activeElement === document.body)
    seekControl?.focus({ preventScroll: true });
  // Opening Branches can commit a field edit on blur, disabling the slider
  // until the worker replies.
  if (
    timeline.matches(":popover-open") && document.activeElement === branchToggle
  )
    scrub.focus({ preventScroll: true });
  seekControl = null;
  if (follow) follow();
  else if (repeats.length) {
    activate(repeat, repeats.shift());
    if (!pending) repeats.length = 0;
  }
}

function start(type, cursor) {
  worker?.terminate();
  worker = new Worker("./worker.js?v=BUILD", { type: "module" });
  worker.onmessage = event => {
    if (event.target === worker) receive(event.data);
  };
  worker.onerror = event => {
    if (event.target !== worker) return;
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
    send({ type: "run", source: input.value });
  }
};
// Reopen the component source, not the ui.click calls that followed it.
edit.onclick = () => {
  if (pending || input.value) return;
  recalled = lastJSX(turns[index]).depth;
  recallDraft = "";
  input.value = turns[recalled].source;
  input.setSelectionRange(0, 0);
  input.scrollTop = 0;
  input.focus({ preventScroll: true });
  edit.disabled = true;
};
input.oninput = () => {
  edit.disabled = !!input.value;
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
    edit.disabled = !!input.value;
    if (recalled <= index && input.value.includes("\n"))
      input.setSelectionRange(0, 0);
  }
};

function showView(id) {
  document.body.classList.toggle("inspecting", id === "inspector");
  for (const button of get("views").children) {
    button.ariaPressed = String(button.getAttribute("aria-controls") === id);
  }
  if (id === "console")
    log.children[index]?.scrollIntoView({
      block: turns[index]?.jsx ? "start" : "nearest",
    });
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
  tip.firstElementChild.textContent = branchName(path) + " · "
    + number(node.depth);
  tip.lastElementChild.textContent = turnLabel(node);
}
function showCurrentTip() {
  if (turns.length) showTip(turns[scrub.valueAsNumber], branch);
}
scrub.onpointermove = event => {
  if (scrub.disabled || event.buttons) return;
  const rect = rail.getBoundingClientRect();
  const i = Math.round((event.clientX - rect.left) / rect.width * maxDepth);
  showTip(turns[Math.max(0, Math.min(i, turns.length - 1))], branch);
};
scrub.onpointerleave = scrub.onpointerdown = showCurrentTip;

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
