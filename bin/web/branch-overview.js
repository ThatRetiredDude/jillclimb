import { color, excerpt, revealRow } from "./branch-map.js?v=BUILD";

// Later departures sit closer to their parent. An earlier fork's longer
// vertical stem then passes to the left of every intervening subtree.
// Horizontal distance counts splits along a lineage, never elapsed time.
function layout(nodes, tips) {
  const branches = tips.map(tip => ({ tip, children: [] }));
  const splits = new Map();
  for (const node of nodes) {
    const at = nodes[node.parent];
    if (!at || node.branch === at.branch) continue;
    if (!splits.has(at)) splits.set(at, { at });
    branches[node.branch].from = splits.get(at);
    branches[at.branch].children.push(branches[node.branch]);
  }
  const order = [];
  const stack = branches.slice(0, 1);
  let columns = 0;
  while (stack.length) {
    const b = stack.pop();
    b.index = order.length;
    order.push(b);
    if (b.from) b.from.last = b;
    let col = b.from?.column ?? 0;
    b.children.sort((a, b) => a.from.at.depth - b.from.at.depth);
    for (const child of b.children) {
      child.from.column ??= ++col;
      stack.push(child);
    }
    columns = Math.max(columns, col);
  }
  // Only half a column of lead-in is needed before the first split.
  return { branches, order, splits, columns: columns + .5 };
}

function svg(name, attributes = {}) {
  const node = document.createElementNS("http://www.w3.org/2000/svg", name);
  for (const [key, value] of Object.entries(attributes))
    node.setAttribute(key, value);
  return node;
}

export function createBranchOverview(container, options) {
  const {
    element,
    number,
    branchName,
    checkpointTitle,
    lineageTitle,
    outcome,
    reports,
    showWindows,
    draftFork,
    dirtyField,
    details,
    compareDetails,
    inspect,
  } = options;
  const title = node => excerpt(node.action || checkpointTitle(node));
  const plot = element("div", "overview-plot");
  const diagram = element("div", "fork-lines");
  const rails = svg("svg", {
    "aria-hidden": true,
    preserveAspectRatio: "none",
  });
  const trace = svg("g", { class: "route" });
  const caption = element("div", "fork-caption");
  caption.append(
    "Check another branch to compare. At least one must stay checked.",
    element(
      "span",
      "preview-hint",
      " Hover a branch to see where it diverged.",
    ),
  );
  diagram.ariaHidden = "true";
  plot.append(diagram);
  const scroller = element("div", "overview-scroll");
  const draftOrigin = element("div", "draft-origin");
  draftOrigin.setAttribute("role", "status");
  scroller.append(plot, draftOrigin);
  const preview = element("div", "pair-preview");
  preview.hidden = true;
  const column = element("div", "compare-column");
  const heading = element("span", "", "In Tiles");
  heading.ariaHidden = "true";
  const solo = element("button", "solo-selection");
  column.append(solo, heading);
  container.append(column, scroller, caption, preview);
  let picked = new Set([0]);
  const busy = new Set();
  let partner;
  let tree;
  let branches = [];
  let live;
  let pointer;
  let initialFocus;
  let traced;
  let tabStop;
  let expanded;
  const x = split => (split.column - .5) / tree.columns;
  const origin = ({ at }) =>
    "From " + branchName(at.branch) + ", checkpoint " + number(at.depth)
    + ", " + title(at);

  // Prefer the free space below the tree. For tall trees use the adjoining
  // workspace instead of shrinking the graph or shifting a hover target.
  function place() {
    if (preview.hidden || !traced) return;
    const bounds = container.getBoundingClientRect();
    if (!bounds.width) return;
    const below = scroller.getBoundingClientRect().bottom;
    preview.classList.remove("floating");
    const fits = below + preview.offsetHeight <= bounds.bottom;
    const row = traced.rows.button.getBoundingClientRect();
    if (fits) {
      preview.style.left = "";
      preview.style.top = (below - bounds.top) + "px";
    } else {
      preview.classList.add("floating");
      const height = preview.offsetHeight;
      const beside = bounds.right + preview.offsetWidth <= innerWidth;
      const y = beside
        ? row.top
        : below + height <= innerHeight
        ? below
        : bounds.top >= height
        ? bounds.top - height
        : row.top > innerHeight - row.bottom
        ? row.top - height
        : row.bottom;
      preview.style.left = (beside ? bounds.right : bounds.left) + "px";
      preview.style.top = Math.max(0, Math.min(y, innerHeight - height)) + "px";
    }
  }
  new ResizeObserver(place).observe(container);
  scroller.addEventListener("scroll", place);

  // Use the endpoint centers, since a history can add space between
  // any two rows. The SVG's coordinates are CSS pixels.
  let end = 0, radius = 0;
  function stem(split, last) {
    return `M${x(split) * end} ${branches[split.at.branch].y} V${
      last.y - radius
    }`;
  }
  function line({ y, from }, until = end) {
    const start = from
      ? `M${x(from) * end} ${y - radius} q0 ${radius} ${radius} ${radius}`
      : `M0 ${y}`;
    return start + " H" + until;
  }
  const path = (branch, d = "") => svg("path", { stroke: color(branch), d });

  function highlight(force = false) {
    if (
      !tree || branches[0]?.y === undefined
      || !container.getClientRects().length
    ) return;
    const focus = document.activeElement;
    plot.classList.toggle(
      "entry-hover",
      pointer !== undefined && focus === initialFocus,
    );
    const b = branches[pointer]
      ?? (focus !== initialFocus && plot.contains(focus)
          && focus.matches("button")
        ? branches[focus.dataset.lineage]
        : undefined);
    if (b === traced && !force) return;
    if (traced)
      traced.rows.button.ariaDescription = traced.rows.detail.textContent
        || null;
    partner?.classList.remove("compared");
    traced?.rows.button.classList.remove("traced");
    traced = b;
    b?.rows.button.classList.add("traced");
    const tracing = !!b || !!picked.size;
    plot.classList.toggle("tracing", tracing);
    trace.replaceChildren();
    // Highlight the checked routes together. Draw their shared
    // stretches once even when many tips inherit the same path.
    const lanes = new Map();
    const stems = new Map();
    for (const id of b ? [b.tip.branch] : picked) {
      let until = end;
      for (let lane = branches[id]; lane;) {
        const seen = lanes.has(lane);
        lanes.set(lane, Math.max(lanes.get(lane) ?? 0, until));
        const { from } = lane;
        if (seen || !from) break;
        if (!stems.has(from) || lane.index > stems.get(from).index)
          stems.set(from, lane);
        until = x(from) * end;
        lane = branches[from.at.branch];
      }
    }
    const visited = new Set();
    for (const [lane, until] of lanes) {
      trace.append(path(lane.tip.branch, line(lane, until)));
      // Include junctions we pass through as well as those where we turn.
      for (const { from } of lane.children) {
        if (x(from) > until) break;
        visited.add(from);
      }
    }
    for (const [from, to] of stems)
      trace.append(path(from.at.branch, stem(from, to)));
    for (const split of tree.splits.values())
      split.label.classList.toggle("off-route", tracing && !visited.has(split));
    const pair = b && b.tip.branch !== expanded
      && reports.automatic(b.tip.branch);
    preview.hidden = !pair;
    if (pair) {
      partner = branches[pair.other].rows.button;
      partner.classList.add("compared");
      preview.replaceChildren(pair.region);
      b.rows.button.ariaDescription = [
        b.rows.detail.textContent,
        pair.description,
      ]
        .filter(Boolean).join(". ");
      place();
    }
  }

  function endpoint(id) {
    const entry = element("div", "branch-entry");
    const row = element("div", "branch-row");
    const button = element("button", "branch-end");
    button.tabIndex = -1;
    button.dataset.lineage = id;
    entry.style.setProperty("--track-color", color(id));
    const name = element("span", "map-tip", branchName(id));
    const caption = element("span", "map-caption");
    const headline = element("span", "map-headline");
    const label = element("bdi");
    const detail = element("code");
    headline.append(name, label);
    caption.append(headline, detail);
    button.append(caption, element("span", "into-branch"));
    button.onclick = () => {
      const top = button.getBoundingClientRect().top;
      inspect(expanded === id ? undefined : id);
      scroller.scrollTop += button.getBoundingClientRect().top - top;
      if (expanded === id)
        revealRow(scroller, details.querySelector("button") ?? details);
    };
    const box = element("input", "branch-pick");
    box.type = "checkbox";
    box.tabIndex = -1;
    box.dataset.lineage = id;
    box.ariaLabel = "Include " + branchName(id) + " in Tiles";
    // Cancel native activation (including Space) while keeping this
    // row reachable by Up and Down in the checkbox column.
    box.onclick = event => {
      if (box.ariaDisabled === "true") event.preventDefault();
    };
    box.onchange = () => {
      if (box.checked) picked.add(id);
      else picked.delete(id);
      selection(box.checked ? id : undefined);
      highlight(true);
      box.scrollIntoView({ block: "nearest" });
    };
    row.append(button, box);
    const activity = element("span", "", "Running…");
    activity.hidden = true;
    caption.append(activity);
    entry.append(row);
    return { entry, row, box, button, label, detail, activity };
  }

  function refreshWindows(openedId) {
    // Discarding a lone draft returns to Main, even with the map closed.
    if (!picked.size && !draftFork()) picked.add(0);
    const ids = [...picked];
    const report = ids.length > 1 ? reports.selected(ids) : null;
    showWindows(ids, report?.diff, openedId);
    return report;
  }

  function selection(openedId) {
    const report = refreshWindows(openedId);
    const draft = draftFork();
    solo.hidden = picked.size < 2;
    solo.textContent = draft ? "Draft only" : "Main only";
    caption.hidden = !!draft || picked.size > 1 || column.hidden;
    for (const { tip, name, rows: { box, detail } } of branches) {
      box.checked = picked.has(tip.branch);
      const last = box.checked && picked.size === 1 && !draft;
      box.ariaDisabled = last ? "true" : null;
      box.title = last
        ? "Check another branch before unchecking this one."
        : "";
      const summary = [name, detail.textContent].filter(Boolean).join(", ");
      box.ariaDescription = last ? summary + ". " + box.title : summary;
    }
    const origin = draft
      ? "Draft fork from " + branchName(draft.branch) + " · "
        + number(draft.depth)
      : "";
    if (draftOrigin.textContent !== origin) draftOrigin.textContent = origin;
    if (expanded != null)
      compareDetails(expanded, picked.has(expanded) ? report?.region : null);
  }

  solo.onclick = () => {
    picked = new Set(draftFork() ? [] : [0]);
    selection();
    if (!dirtyField()) branches[0].rows.box.focus();
    highlight(true);
  };

  function identify(b) {
    const { tip, rows: { button }, from } = b;
    const active = tip.branch === live;
    // Only background runs need a second status outside their REPL.
    const working = !active && busy.has(tip.branch);
    b.rows.activity.hidden = !working;
    b.rows.detail.hidden = working;
    button.ariaCurrent = active ? "true" : null;
    button.ariaLabel = "Inspect " + branchName(tip.branch)
      + ". " + b.name + (from ? ". " + origin(from) : "")
      + (active ? ". Focused branch" : "") + (working ? ". Running" : "");
  }

  function draw(nodes, tips, scope) {
    expanded = scope;
    const previous = branches;
    tree = layout(nodes, tips);
    branches = tree.branches;
    const n = branches.length;
    column.hidden = n < 2;
    caption.lastElementChild.hidden = n < 2;
    for (const b of previous.slice(n)) {
      b.rows.entry.remove();
      picked.delete(b.tip.branch);
    }
    if (!n) return;
    const network = svg("g");
    rails.replaceChildren(network, trace);
    diagram.replaceChildren(rails);
    plot.style.setProperty("--columns", tree.columns);
    for (const split of tree.splits.values()) {
      const { at } = split;
      network.append(split.path = path(at.branch));
      const mark = element("span", "split-mark", number(at.depth));
      mark.style.left = (x(split) * 100) + "%";
      mark.style.setProperty("--track-color", color(at.branch));
      diagram.append(mark);
      split.label = mark;
    }
    let prev = diagram;
    for (const b of tree.order) {
      const id = b.tip.branch;
      b.name = lineageTitle(b.tip);
      b.rows = previous[id]?.rows ?? endpoint(id);
      const { button, label, detail, box, entry } = b.rows;
      box.hidden = column.hidden;
      label.textContent = b.name;
      const latest = title(b.tip);
      detail.textContent = latest !== b.name
        ? "Tip · " + latest
        : outcome(b.tip) || (b.tip.output.completion ?? "");
      button.ariaDescription = detail.textContent || null;
      identify(b);
      network.append(b.path = path(id));
      button.ariaExpanded = String(id === expanded);
      if (id === expanded) {
        if (entry !== details.parentElement) entry.append(details);
        button.setAttribute("aria-controls", details.id);
      } else button.removeAttribute("aria-controls");
      button.style.setProperty("--start", b.from ? x(b.from) : 0);
      if (prev.nextSibling !== entry) prev.after(entry);
      prev = entry;
    }
    selection();
    fit();
  }

  // If junction numbers no longer fit between splits, keep the dot.
  // Its number and notebook title are also given when tracing the branch.
  function fit() {
    if (!branches.length) return;
    const bounds = diagram.getBoundingClientRect();
    if (!bounds.width) return;
    end = bounds.width;
    const space = end / tree.columns;
    radius = Math.min(5, space / 4);
    for (const b of branches) {
      const { top, height } = b.rows.row.getBoundingClientRect();
      b.y = top + height / 2 - bounds.top;
    }
    for (const split of tree.splits.values()) {
      const { label, at, last, path } = split;
      path.setAttribute("d", stem(split, last));
      label.style.top = branches[at.branch].y + "px";
      label.classList.toggle("dot", space < 8 + label.textContent.length * 7);
    }
    for (const b of branches) b.path.setAttribute("d", line(b));
    highlight(true);
  }
  new ResizeObserver(fit).observe(diagram);

  function stop(rows) {
    if (tabStop) tabStop.button.tabIndex = tabStop.box.tabIndex = -1;
    tabStop = rows;
    if (rows) rows.button.tabIndex = rows.box.tabIndex = 0;
  }

  function show(id, candidate) {
    const current = candidate ? undefined : id;
    const changed = live !== current;
    const previous = branches[live];
    live = current;
    const b = branches[id];
    if (!b) return;
    if (changed) {
      if (previous) identify(previous);
      if (!candidate) identify(b);
    }
    if (!plot.contains(document.activeElement)) {
      stop(b.rows);
      if (changed && expanded == null)
        revealRow(scroller, b.rows.button);
    }
    highlight();
  }

  plot.onpointerover = plot.onpointermove = event => {
    if (event.pointerType === "touch") return;
    pointer = event.target.closest("button")?.dataset.lineage;
    highlight();
  };
  container.onpointerleave = () => {
    pointer = undefined;
    highlight();
  };
  plot.onfocusin = event => {
    if (event.target.dataset.lineage)
      stop(branches[event.target.dataset.lineage]?.rows);
    pointer = undefined;
    highlight(true);
  };
  plot.onfocusout = event => {
    if (event.target === initialFocus) initialFocus = undefined;
    queueMicrotask(highlight);
  };
  plot.onkeydown = event => {
    const b = branches[event.target.dataset.lineage];
    if (!b || event.altKey || event.ctrlKey || event.metaKey) return;
    const i = b.index;
    const picking = event.target === b.rows.box;
    let target;
    switch (event.key) {
      case "ArrowRight":
        if (picking) return;
        inspect(b.tip.branch, true);
        break;
      case "ArrowLeft":
        if (picking) {
          event.preventDefault();
          focus(b.tip.branch);
          return;
        }
        if (expanded === b.tip.branch) {
          inspect();
          break;
        }
        target = branches[b.from?.at.branch];
        break;
      case "ArrowUp":
        target = tree.order[i - 1];
        break;
      case "ArrowDown":
        target = tree.order[i + 1];
        break;
      case "Home":
        target = tree.order[0];
        break;
      case "End":
        target = tree.order.at(-1);
        break;
      default:
        return;
    }
    event.preventDefault();
    if (target) focus(target.tip.branch, false, picking);
  };

  function focus(id, initial = false, picking = false) {
    const rows = branches[id]?.rows;
    const button = picking ? rows?.box : rows?.button;
    initialFocus = initial ? button : undefined;
    pointer = undefined;
    stop(rows);
    button?.focus();
    highlight();
  }

  function dismissFloat() {
    if (preview.hidden || !preview.classList.contains("floating")) return false;
    preview.hidden = true;
    return true;
  }

  return {
    draw,
    show,
    focus,
    dismissFloat,
    refreshWindows,
    include(id) {
      picked.add(id);
    },
    follow(from, to) {
      if (picked.has(from))
        picked = new Set(Array.from(picked, id => id === from ? to : id));
    },
    running(id, active) {
      if (active) busy.add(id);
      else busy.delete(id);
      if (branches[id]) identify(branches[id]);
    },
    reset() {
      picked = new Set([0]);
      busy.clear();
    },
  };
}
