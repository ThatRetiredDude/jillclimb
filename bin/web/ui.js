import {
  color,
  createBranchMap,
  excerpt,
  revealRow,
} from "./branch-map.js?v=BUILD";
import { createDifferences } from "./branch-difference.js?v=BUILD";
import { createBranchOverview } from "./branch-overview.js?v=BUILD";
import { createBranchReports } from "./branch-report.js?v=BUILD";
import { createBranchWindows } from "./branch-windows.js?v=BUILD";
import { windowVersion } from "./checkpoint.js?v=BUILD";
import { fitWorkspaceTabs } from "./workspace-tabs.js?v=BUILD";
import { sourceInspector } from "./function-source.js?v=BUILD";

const get = id => document.getElementById(id);
const sources = [...get("example").content.querySelectorAll("code")].map(code =>
  code.textContent
);
const example = {
  sources,
  alternatives: [
    { source: "altitude" },
    { source: "ui.click(1)", action: "Climb +10" },
  ],
};
const log = get("log");
let stage = get("stage");
const branchToggle = get("branch-toggle");
const timeline = get("timeline");
const allBranches = get("all-branches");
const allSteps = get("all-steps");
const compareStep = get("compare-step");
const compared = get("comparison");
const scrub = get("scrub");
const scrubTip = get("scrub-tip");
let input = get("input");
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
let headings = [];
// Undefined opens the overview, null shows all steps, an ID inspects one path.
let scope;
let mapDirty = true;
let branch;
let turns = [];
let index = 0;
let warning;
let epoch;
let nextRequest = 0;
let mainRequest, saving;
let active, loading;
function element(tag, name, text) {
  const node = document.createElement(tag);
  if (name) node.className = name;
  if (text !== undefined) node.textContent = text;
  return node;
}

// Keep a temporary lock distinct from a missing checkpoint.
function lockButton(button, busy, unavailable = false) {
  button.disabled = busy || unavailable;
  button.ariaBusy = String(busy && !unavailable);
}

const browses = el =>
  el.closest("#workspaces, .transport")
  || el === get("window-toggle")
  || el.closest("#views, .source-binding, .function-source")
  || (timeline.contains(el)
    && el.dataset.checkpoint === undefined);
function afterRestore(control) {
  if (log.contains(control)) {
    const checkpoint = turns[Number(control.textContent) - 1];
    const path = branch;
    return () => select(checkpoint, path);
  }
  if (timeline.contains(control) && control.dataset.checkpoint) {
    const checkpoint = nodes[Number(control.dataset.checkpoint)];
    const path = map.targetPath(checkpoint);
    // Committing a field may create another path through this checkpoint.
    return () => select(checkpoint, path, control);
  }
}
const dirtyField = () => !comparing() && active?.guest.dirtyField();
const comparing = () => timeline.parentElement.classList.contains("comparing");

const drawer = matchMedia("(width < 1024px)");
function showStage(open) {
  stage.hidden = !open;
  get("window-toggle").ariaExpanded = String(open);
}
get("window-toggle").onclick = () => showStage(stage.hidden);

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
      handle.ariaValueMax = String(stage.parentElement.clientWidth - 340);
      resize(preferred);
    }).observe(stage.parentElement);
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
        : 100 * (event.clientY - get("window").getBoundingClientRect().top)
          / rect.height,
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
    // CSS may have shortened the preview to leave room for the editor.
    const size = width
      ? Number(handle.ariaValueNow)
      : 100 * handle.parentElement.offsetHeight / workspace.clientHeight;
    resize(size + step);
    save();
  };
}
splitter(get("split"), "window-height");
splitter(get("inspector-split"), "inspector-width");

function lastJSX(turn) {
  while (turn && !turn.jsx) turn = nodes[turn.parent];
  return turn;
}

get("window-help").onclick = () => get("window-api").showModal();

const tokens = new RegExp(
  [
    /(?<comment>\/\/[^\r\n\u2028\u2029]*|\/\*[\s\S]*?(?:\*\/|$))/,
    /(?<string>"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|`(?:[^`\\]|\\.)*`)/,
    /(?<keyword>\b(?:let|const|var|function|async|await|return|new|void|throw|if|else|for|while|of|in|class|this|try|catch|typeof)\b|=>)/,
    /(?<tag><\/?(?:[a-zA-Z_$][\w$.-]*(?=[\s/>])|>))/,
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

function checkpointTitle(turn) {
  if (turn.action) {
    const verb = turn.source.startsWith("ui.change(") ? "Changed" : "Clicked";
    return `${verb} “${turn.action}”`;
  }
  if (turn.source === sources[1]) return "Open Climb";
  const line = turn.source.trimStart().split(/[\r\n\u2028\u2029]/, 1)[0];
  if (line.startsWith("//")) return line.slice(2).trim() || line;
  return line || "Empty script";
}

function outcome(node) {
  const { output, variables } = node;
  const text = typeof output === "string"
    ? output
    : output.diagnostic || output.log
      || (output.completion === "undefined" ? null : output.completion);
  const first = text?.trimStart().split(/[\r\n\u2028\u2029]/, 1)[0];
  if (first) return excerpt(first);

  const prev = nodes[node.parent]?.variables;
  if (!variables || prev?.version !== 2) return "";
  for (const item of variables.items) {
    const key = bindingName(variables, item);
    if (key === null || item.kind === "function") continue;
    const before = prev.items.find(other =>
      other.binding === item.binding && bindingName(prev, other) === key
    );
    const old = before && (before.state || valueText(before));
    const next = item.state || valueText(item);
    if (old === next || (!before && prev.truncated)) continue;
    const shadowed = item.binding === "global"
      && variables.items.some(other =>
        other.binding !== "global" && bindingName(variables, other) === key
      );
    const name = (shadowed ? "globalThis." : "") + propertyName(key);
    return excerpt(name + (before ? " " + old + " → " : " = ") + next);
  }
  return "";
}

const map = createBranchMap(get("branch-map"), {
  element,
  number,
  branchName,
  outcome,
  checkpointTitle,
  isHeading: ({ source }) =>
    source === sources[1] || source.trimStart().startsWith("//"),
  restore: select,
  collapse: () => inspect(),
});
// Let an author's last heading survive subsequent button clicks. A fork
// only uses headings of its own, so all its siblings don't inherit one name.
function lineageTitle(tip) {
  const heading = headings[tip.branch];
  return excerpt(
    heading
      ? checkpointTitle(heading)
      : tip.action || checkpointTitle(tip),
  );
}

let differences;
const historyIndex = () => differences ??= createDifferences(nodes, tips);
const reports = createBranchReports({
  element,
  number,
  branchName,
  checkpointTitle,
  outcome,
  differences: historyIndex,
});
compareStep.onclick = () => {
  compared.hidden = !compared.hidden;
  compareStep.ariaExpanded = String(!compared.hidden);
  if (!compared.hidden) compared.scrollIntoView({ block: "nearest" });
};

const windows = createBranchWindows({
  changed,
  nextBranch: () => tips.length,
  confirmDiscard,
  draftChanged: () => {
    mapDirty = true;
    updateMap(index);
  },
  browses,
  afterRestore,
  lockButton,
  revealEditor() {
    if (!timeline.hidden && drawer.matches)
      showPane(false, { focus: false });
  },
  include(id) {
    overview.include(id);
    mapDirty = true;
    updateMap(index, false);
  },
  get,
  element,
  number,
  branchName,
  at: (id, depth) => historyIndex().at(id, depth),
  parent: step => nodes[step.parent],
  post,
  cell,
  variables: renderVariables,
  outcome,
  title: step => excerpt(step.action || checkpointTitle(step)),
  follow(from, to, focused) {
    overview.follow(from, to);
    if (focused && scope === from) scope = to;
  },
  running: (id, busy) => overview.running(id, busy),
});
const overview = createBranchOverview(get("branch-overview"), {
  reports,
  details: get("branch-details"),
  compareDetails(id, pinned) {
    const pair = !pinned && reports.automatic(id);
    compareStep.hidden = !pinned && !pair;
    compared.replaceChildren();
    if (pinned) {
      compareStep.lastChild.textContent = "Differences across open REPLs";
      compared.append(pinned);
    } else if (pair) {
      compareStep.lastChild.textContent = "Differences from "
        + branchName(pair.other);
      compared.append(pair.region);
    }
  },
  showWindows: windows.show,
  draftFork: () => windows.draft,
  dirtyField,
  lineageTitle,
  outcome,
  element,
  number,
  branchName,
  checkpointTitle,
  inspect,
});

function pathControls() {
  scrub.max = turns.length - 1;
  get("total").textContent = number(turns.length - 1);
}
// Resizing the guest or rewrapping its source can push the last output
// offscreen. Follow it only while the reader is already at the end.
let logWidth, logHeight, following;
function trackEnd() {
  if (log.clientHeight) {
    const padding = parseFloat(getComputedStyle(log).paddingBottom);
    const atEnd = log.scrollHeight - log.clientHeight - log.scrollTop
      <= padding + 1;
    following = atEnd ? log.children[index] : null;
  }
}
log.onscroll = () => {
  if (logWidth === log.clientWidth && logHeight === log.clientHeight)
    trackEnd();
};
new ResizeObserver(() => {
  logWidth = log.clientWidth;
  logHeight = log.clientHeight;
  if (following && following === log.children[index] && logHeight)
    log.scrollTop = log.scrollHeight;
  trackEnd();
}).observe(log);
let logged;
function buildHistory() {
  turns = [];
  for (let node = tips[branch]; node; node = nodes[node.parent])
    turns.push(node);
  turns.reverse();
  pathControls();
}
function transcript() {
  if (logged === tips[branch]) return;
  logged = tips[branch];
  log.replaceChildren();
  for (const node of turns) log.append(cell(node, seek));
}

// Fold verbose inputs independently of stdout and the return value.
function cell(node, visit, compact = false) {
  const { source, output, action, depth: i } = node;
  const turn = element("article");
  const button = element("button", "step-number", number(i));
  button.title = "Go to step " + number(i);
  button.onclick = () => visit(i);
  const code = highlight(source);
  if (action)
    code.append(element("span", "comment", "  // " + checkpointTitle(node)));
  turn.append(button);
  let body = turn, result = turn;
  if (compact && (action || source.length > 100 || source.includes("\n"))) {
    body = element("details", "cell-source");
    body.append(
      element("summary", "", excerpt(action || checkpointTitle(node))),
    );
    turn.append(body);
    if (
      action && !output.log && !output.diagnostic
      && (output.completion === null || output.completion === "undefined")
    ) {
      // A silent UI gesture is most useful as its observed state change.
      result = body;
      const effect = outcome(node);
      if (effect) turn.append(element("pre", "", effect));
    }
  }
  body.append(code);
  if (typeof output === "string") {
    // Earlier checkpoints saved one string and did not record its outcome.
    if (output) turn.append(element("pre", "", output));
  } else {
    if (output.log)
      turn.append(element("pre", "", output.log.replace(/\n$/, "")));
    if (output.completion !== null)
      result.append(element("pre", "", output.completion));
    if (output.diagnostic !== null)
      turn.append(element("pre", "error", output.diagnostic));
  }
  return turn;
}

function buildTree(history) {
  differences = undefined;
  if (nodes[0] !== history[0]) {
    scope = undefined;
    overview.reset();
    windows.reset();
  }
  nodes = history;
  tips = [];
  headings = [];
  for (const [id, node] of nodes.entries()) {
    node.id = id;
    node.children = [];
    const parent = nodes[node.parent];
    node.depth = parent ? parent.depth + 1 : 0;
    node.forkDepth = parent
      ? parent.forkDepth + Number(node.branch !== parent.branch)
      : 0;
    parent?.children.push(node);
    tips[node.branch] = node;
    if (id && !node.action && node.source.trimStart().startsWith("//"))
      headings[node.branch] = node;
  }
  mapDirty = true;
}

function updateMap(i, reveal = true) {
  if (timeline.hidden) {
    if (mapDirty) {
      mapDirty = false;
      overview.refreshWindows();
    }
    return;
  }
  if (mapDirty) {
    mapDirty = false;
    const all = scope === null;
    const inline = scope != null;
    const details = get("branch-details"), panel = get("branch-overview");
    panel.hidden = all;
    details.hidden = scope === undefined;
    allBranches.hidden = !all;
    allSteps.hidden = all;
    get("map-title").textContent = all ? "All steps" : "Branches";
    if (scope !== undefined) {
      details.ariaLabel = inline ? branchName(scope) + " steps" : "All steps";
      map.draw(nodes, tips, scope);
    }
    if (all) {
      compareStep.hidden = true;
      if (panel.nextElementSibling !== details) panel.after(details);
      overview.refreshWindows();
    } else {
      overview.draw(nodes, tips, scope);
    }
  }
  if (scope !== null) overview.show(branch, active?.candidate);
  if (scope !== undefined) {
    const shown = windows.displayed(scope);
    if (shown) map.show(shown, scope, reveal);
    else map.show(turns[i], branch, reveal);
  }
}

function inspect(next, enter = false) {
  const previous = scope;
  scope = next;
  compared.hidden = true;
  compareStep.ariaExpanded = "false";
  mapDirty = true;
  updateMap(scrub.valueAsNumber, false);
  if (dirtyField()) return;
  if (next === null || (next !== undefined && enter)) map.focus();
  else if (next !== undefined) overview.focus(next);
  else if (previous === null) allSteps.focus();
  else overview.focus(previous ?? branch);
}
allSteps.onclick = () => inspect(null);
allBranches.onclick = () => inspect(undefined);

function showPane(open, { focus = true } = {}) {
  const cell = log.children[index];
  const bounds = cell?.getBoundingClientRect();
  const viewport = log.getBoundingClientRect();
  const visible = bounds?.top < viewport.bottom && bounds.bottom > viewport.top;
  timeline.hidden = !open;
  branchToggle.ariaExpanded = String(open);
  branchToggle.title = open ? "Close branch pane" : "Open branch pane";
  if (open) {
    positionDrawer();
    mapDirty = true;
    updateMap(index);
    map.setBusy(!!loading);
    if (focus && !dirtyField()) overview.focus(branch, true);
  } else {
    if (focus && !dirtyField())
      branchToggle.focus({
        preventScroll: true,
      });
    if (!pending && scrub.valueAsNumber !== index) preview(index);
  }
  if (turns.length)
    get("checkpoint-caption").textContent = checkpointCaption(index);
  // Opening a sidebar can wrap lines of source above the selected cell.
  if (visible) revealRow(log, cell);
}
branchToggle.onclick = () => showPane(timeline.hidden);
const strip = get("workspaces"), appHeader = strip.closest("header");
fitWorkspaceTabs(strip);
function positionDrawer() {
  if (drawer.matches && !timeline.hidden)
    document.body.style.setProperty(
      "--drawer-top",
      appHeader.getBoundingClientRect().bottom + "px",
    );
}
new ResizeObserver(() => {
  const root = document.documentElement.style;
  root.setProperty("--sticky-offset", -strip.offsetTop + "px");
  root.scrollPaddingTop = appHeader.offsetHeight - strip.offsetTop + "px";
  positionDrawer();
}).observe(appHeader);
document.addEventListener("scroll", positionDrawer);
document.addEventListener("focusin", ({ target }) => {
  if (
    drawer.matches && !timeline.hidden
    && !target.closest("header, #timeline, dialog")
  ) showPane(false, { focus: false });
});
get("scrim").onpointerdown = e => e.preventDefault();
get("scrim").onclick = () => showPane(false);
document.addEventListener("keydown", event => {
  if (
    event.key === "Escape" && !event.target.closest("dialog")
    && !timeline.hidden && scope !== null
    && overview.dismissFloat()
  ) {
    event.preventDefault();
    event.stopPropagation();
  }
}, true);
timeline.onkeydown = event => {
  if (event.key === "Escape") {
    event.preventDefault();
    if (scope === undefined) showPane(false);
    else inspect(undefined);
  }
};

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
  const variables = turns[i].variables;
  get("count").textContent = variables
    ? variables.items.length + (variables.truncated ? "+" : "")
    : "";
  renderVariables(get("variables"), turns[i], i === index);
}

function samePreview(a, b) {
  // Learning where a function was defined isn't a change to its value.
  if (a.kind === "function" && b.kind === "function")
    return valueText(a) === valueText(b);
  return JSON.stringify(a) === JSON.stringify(b);
}

function renderVariables(panel, step, restored = true) {
  const { list, update } = sourceInspector(panel, {
    element,
    highlight,
    reveal: () => showView("inspector"),
    branchName,
    number,
    color,
  });
  const definitions = new Map();
  const opened = new Set(
    [...panel.querySelectorAll("details[open]")].map(row => row.dataset.key),
  );
  const { variables } = step;
  const previous = nodes[step.parent]?.variables;
  list.replaceChildren();
  if (!variables) {
    list.append(
      element(
        "p",
        "empty",
        restored
          ? "Preview unavailable"
          : "Release to inspect this checkpoint",
      ),
    );
    return update(definitions);
  }
  if (!variables.items.length)
    list.append(element("p", "empty", "No global variables yet."));
  for (const item of variables.items) {
    const expandable = item.fields?.length || item.truncated;
    const row = element(expandable ? "details" : "div", "variable");
    const key = bindingName(variables, item);
    if (key !== null) row.dataset.key = JSON.stringify([item.binding, key]);
    const point = item.kind === "function" && key !== null
      && Number.isSafeInteger(item.definition?.cell)
      && nodes[item.definition.cell];
    const headline = element(
      expandable ? "summary" : point ? "button" : "div",
      "binding",
    );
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
    if (point && !expandable)
      definitions.set(row.dataset.key, {
        ...item.definition,
        point,
        label: (shadowed ? "globalThis." : "") + propertyName(key),
        trigger: headline,
      });
    const before = key !== null
      && previous?.items.find(v =>
        v.binding === item.binding && bindingName(previous, v) === key
      );
    const value = valueNode(item);
    headline.append(name);
    if (before && !samePreview(item, before)) {
      row.classList.add("changed");
      const previousValue = before.state || valueText(before);
      const from = element("span", "previous", previousValue);
      from.title = "Previously " + previousValue;
      name.title += " · " + from.title;
      const transition = element("span", "transition");
      transition.append(from, " → ", value);
      headline.append(transition);
    } else headline.append(value);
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
    list.append(row);
  }
  if (variables.truncated)
    list.append(element("p", "empty", "More variables not shown"));
  update(definitions);
}

const runtime = get("runtime");
const runtimeKey = "jillclimb.runtime-open";
try {
  runtime.open = localStorage.getItem(runtimeKey) === "true";
} catch {}
// The native toggle event can arrive a frame after stale charts are revealed.
new MutationObserver(() => {
  showRuntime(scrub.valueAsNumber);
  try {
    localStorage.setItem(runtimeKey, String(runtime.open));
  } catch {}
}).observe(runtime, { attributeFilter: ["open"] });
function showRuntime(i) {
  if (!runtime.open || !turns[i]) return;
  showMetric("fuel", i);
  showMetric("memory", i);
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
  // A round cap stays circular when the chart stretches to fit the panel.
  draw("path", {
    class: "metric-cursor",
    d: "M" + points[i] + "h0",
    "stroke-linecap": "round",
    "stroke-width": 5,
    "vector-effect": "non-scaling-stroke",
  });
}

function checkpointCaption(i) {
  if (i < turns.length - 1)
    return `Next input forks from ${branchName(turns[i].branch)} · ${
      number(i)
    }.`;
  if (i && turns[i].branch !== turns[i - 1].branch) {
    if (timeline.hidden) return "Open Branches to revisit either path.";
    const parent = turns[i - 1];
    return `Last shared with ${branchName(parent.branch)} at ${
      number(parent.depth)
    }.`;
  }
  return checkpointTitle(turns[i]);
}

function position(i) {
  scrub.value = i;
  const current = `${branchName(branch)}, checkpoint ${
    i + 1
  } of ${turns.length}`;
  scrub.setAttribute("aria-valuetext", current);
  get("local-latest").hidden = i === turns.length - 1;
  get("position").textContent = number(i);
}

function preview(i, revealOutput = false) {
  transcript();
  position(i);
  for (let n = 0; n < turns.length; n++) {
    const turn = log.children[n];
    turn.classList.toggle("future", n > i);
    turn.firstChild.ariaCurrent = n === i ? "step" : null;
  }
  if (i !== index || active.guestPreview) {
    active.guest.render(turns[i], i === index);
    active.guestPreview = i !== index;
  }
  showVariables(i);
  showRuntime(i);
  const blank = turns[0].source === sources[0];
  const future = i < turns.length - 1;
  get("checkpoint-caption").textContent = checkpointCaption(i);
  get("rejections").hidden = turns[i].output?.unhandled !== true;
  if (warning) {
    hint(warning, true);
  } else if (blank && i === 0) {
    hint("Start with a // comment to name your next checkpoint in Branches.");
  } else if (
    blank && turns[i].windowVersion !== windowVersion && lastJSX(turns[i])
  ) {
    hint(
      "Choose Edit JSX, rewind to step 01, then run the code to get updated interactions on a new fork.",
    );
  } else {
    hint("Enter to run · Shift+Enter for a new line");
  }
  const article = log.children[i];
  if (turns[i].jsx && !article.querySelector("pre")) {
    // Start at the component definition, not its closing tags.
    revealRow(log, article, "start");
  } else if (revealOutput) {
    // The log may fill several screens. Show the outcome instead of just
    // bringing the first part of the new cell into view.
    const output = article.lastElementChild;
    const tallError = output.matches("pre.error")
      && output.clientHeight > log.clientHeight;
    if (tallError) revealRow(log, output, "start");
    else log.scrollTop = log.scrollHeight;
  } else {
    // Keep the cursor in context on reload without shifting cells under a click.
    revealRow(
      log,
      article,
      pending === "init" && future ? "center" : "nearest",
    );
  }
  trackEnd();
  updateMap(i);
}

function controls() {
  const busy = !!pending;
  const running = pending === "run";
  get("status").textContent = busy
    ? (running ? "Running…" : pending === "cancel" ? "Stopping…" : "Loading…")
    : !turns.length
    ? "Unavailable"
    : saving != null
    ? "Saving…"
    : warning
    ? "Not saved"
    : active?.candidate
    ? "Unsaved fork"
    : "Saved locally";
  get("status").classList.toggle(
    "saved",
    !busy && !active?.candidate && saving == null && turns.length && !warning,
  );
  get("status").title = warning || "";
  get("reset").disabled = !!loading;
  edit.hidden = !lastJSX(turns[index]);
  edit.disabled = !!loading || !!input.value;
  lockButton(get("local-latest"), busy);
  get("fork-here").disabled = !!windows.draft || !!loading || !turns.length;
  lockButton(get("back"), busy, !turns.length || !index);
  lockButton(get("next"), busy, index >= turns.length - 1);
  branchToggle.disabled = !turns.length;
  if (!timeline.hidden) map.setBusy(!!loading);
  scrub.disabled = turns.length < 2;
  scrub.ariaDisabled = String(busy || scrub.disabled);
  input.disabled = !turns.length;
  input.readOnly = busy;
  run.disabled = !turns.length || (busy && !running);
  run.querySelector("span").textContent = running
    ? "Stop"
    : index < turns.length - 1
    ? "Fork & run"
    : "Run";
  run.title = running
    ? "Stop this computation"
    : index < turns.length - 1
    ? "Fork at this step (Enter)"
    : "Run in " + branchName(branch) + " (Enter)";
  run.classList.toggle("stop", running);
}

function post(message) {
  const request = ++nextRequest;
  if (message.type === "focus") saving = request;
  worker.postMessage({ ...message, request, epoch });
  return request;
}

function send(message) {
  loading = pending = message.type;
  controls();
  mainRequest = post(message);
}

function applyHistory(m) {
  if (m.type !== "state") return;
  ({ epoch, warning } = m);
  if (m.turns) buildTree(m.turns);
  else if (m.appended) {
    nodes.push(m.turn);
    buildTree(nodes);
  } else {
    // Restoring a legacy checkpoint can fill in a missing inspection.
    const point = nodes[m.index];
    if (!point.variables || point.view !== m.turn.view) {
      differences = undefined;
      mapDirty = true;
    }
    point.variables = m.turn.variables;
    point.view = m.turn.view;
  }
}

function changed(f, append) {
  active = f;
  pending = loading || f.pending;
  stage = get("stage");
  input = f.input;
  branch = f.id;
  if (turns.at(-1) !== tips[branch]) buildHistory();
  index = f.step.depth;
  const name = branchName(branch);
  get("window-toggle").ariaLabel = "Preview for " + name;
  timeline.parentElement.style.setProperty("--track-color", color(branch));
  if (comparing()) {
    position(index);
    updateMap(index);
  } else {
    preview(index, append);
    if (f.problem || (f.notice && !warning))
      hint(f.problem || f.notice, !!f.problem);
  }
  controls();
}

function receive(message) {
  if (message.session != null && message.epoch !== epoch) return;
  if (message.type === "focused") {
    const issue = message.warning || message.message;
    if (message.request === saving) saving = undefined;
    else if (!issue) return;
    if (issue !== warning) {
      warning = issue;
      if (issue) hint(issue, true);
    }
    controls();
    return;
  }
  if (message.session != null) {
    applyHistory(message);
    windows.receive(message);
  } else if (message.request === mainRequest) {
    const opening = loading === "init";
    loading = pending = saving = null;
    if (message.type === "state") {
      applyHistory(message);
      windows.select(nodes[message.index], message.branch, { init: true });
      if (message.seeded) {
        showStage(true);
        const beside = matchMedia("(width >= 1024px)").matches;
        if (beside || !timeline.hidden) showPane(beside, { focus: false });
      }
      if (opening) introduce(message.seeded);
    } else if (turns.length) {
      changed(active);
      hint(message.message, true);
    } else {
      active = branch = undefined;
      input = get("input");
      stage = get("stage");
      log.textContent = message.message;
      get("rejections").hidden = true;
      get("variables").replaceChildren();
      get("count").textContent = "";
      if (!timeline.hidden) showPane(false);
      map.draw([], []);
      get("checkpoint-caption").textContent = "";
      branchToggle.removeAttribute("aria-label");
      get("position").textContent = get("total").textContent = "–";
      for (const metric of document.querySelectorAll(".metrics > div")) {
        metric.querySelector("strong").textContent = "–";
        metric.querySelector("svg").replaceChildren();
      }
      hint("reset to retry with a fresh session");
    }
  }
  controls();
}

function start(type) {
  epoch = undefined;
  worker?.terminate();
  worker = new Worker("./worker.js?v=BUILD", { type: "module" });
  worker.onmessage = event => {
    if (event.target === worker) receive(event.data);
  };
  worker.onerror = event => {
    if (event.target !== worker) return;
    turns = [];
    windows.reset();
    overview.reset();
    receive({
      request: mainRequest,
      type: "error",
      message: event.message || "could not load the interpreter",
    });
  };
  send({ type, ...example });
}

function seek(i) {
  select(turns[i], branch);
}
function select(node, path, control) {
  if (loading || !node) return;
  windows.select(node, path);
  control?.focus({ preventScroll: true });
}
scrub.oninput = () => pending ? position(index) : preview(scrub.valueAsNumber);
scrub.onchange = () => {
  if (!pending) seek(scrub.valueAsNumber);
};
get("back").onclick = () => seek(index - 1);
get("next").onclick = () => seek(index + 1);
get("local-latest").onclick = () => {
  seek(turns.length - 1);
  scrub.focus({ preventScroll: true });
};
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
      if (turns.length) send({ type: "reset", ...example });
      else start("reset");
    },
  );
};

input.form.onsubmit = event =>
  loading || !active ? event.preventDefault() : active.submit(event);
// Reopen the component source, not the ui.click calls that followed it.
edit.onclick = () => {
  showView("console");
  active.prompt.load(lastJSX(turns[index]).depth);
};

function showView(id) {
  if (!timeline.hidden && drawer.matches)
    showPane(false);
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

const intro = get("intro"), introKey = "jillclimb.intro";
function rememberIntro(value) {
  try {
    localStorage.setItem(introKey, value);
  } catch {}
}
get("about-demo").onclick = () => intro.showModal();
intro.onsubmit = intro.oncancel = () => rememberIntro("dismissed");

function introduce(seeded) {
  let status;
  try {
    status = localStorage.getItem(introKey);
  } catch {}
  if (status === "dismissed" || (!seeded && status !== "pending")) return;
  // Reloading restores saved work even if nobody saw the intro yet.
  rememberIntro("pending");
  // A direct link to a report should show that report first.
  const modal = document.querySelector("dialog:modal");
  if (!modal) intro.showModal();
  else if (modal !== intro)
    modal.addEventListener("close", () => introduce(seeded), { once: true });
}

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

scrub.onpointermove = event => {
  if (scrub.disabled || event.buttons || event.pointerType === "touch") return;
  const rect = scrub.getBoundingClientRect();
  const fraction = Math.min(
    1,
    Math.max(0, (event.clientX - rect.left) / rect.width),
  );
  const i = Math.round(fraction * (turns.length - 1));
  scrubTip.textContent = number(i) + " · " + checkpointTitle(turns[i]);
  scrubTip.hidden = false;
};
scrub.onpointerleave = scrub.onpointerdown = () => scrubTip.hidden = true;

const favicon = document.createElement("link");
favicon.rel = "icon";
favicon.type = "image/svg+xml";

// The image policy only allows blobs. Give the standalone SVG the colors
// it inherits from the page so the tab icon matches the header.
function updateFavicon() {
  const mark = document.querySelector(".mark");
  const colors = getComputedStyle(mark);
  const icon = mark.cloneNode(true);
  icon.style.color = colors.color;
  icon.style.setProperty("--surface", colors.getPropertyValue("--surface"));
  const svg = new XMLSerializer().serializeToString(icon);
  const previous = favicon.href;
  favicon.href = URL.createObjectURL(new Blob([svg], { type: favicon.type }));
  if (previous) URL.revokeObjectURL(previous);
}

function theme(dark) {
  document.documentElement.classList.toggle("dark", dark);
  updateFavicon();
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
document.head.append(favicon);
get("theme").onclick = () => {
  systemTheme.onchange = null;
  const dark = !document.documentElement.classList.contains("dark");
  theme(dark);
  try {
    localStorage.setItem("jillclimb.theme", dark ? "dark" : "light");
  } catch {}
};

start("init");
