// A background REPL can finish while somebody is working elsewhere
// on the page. Reveal its result only inside its own scrollport.
export function revealRow(list, row, align = "nearest") {
  const viewport = list.getBoundingClientRect();
  if (!viewport.height) return;
  const r = row.getBoundingClientRect();
  const start = r.top - viewport.top;
  const end = r.bottom - viewport.bottom;
  if (align === "start") list.scrollTop += start;
  else if (align === "center") list.scrollTop += (start + end) / 2;
  else if (start < 0 && end < 0) list.scrollTop += Math.max(start, end);
  else if (start > 0 && end > 0) list.scrollTop += Math.min(start, end);
}

// Show side branches before the original continuation. Its line passes
// to the left of their subtrees, so even interleaved histories don't cross.
// Siblings reuse a lane. Only a fork within a fork needs another one.
function traversal(nodes) {
  const order = [];
  const stack = nodes.slice(0, 1);
  while (stack.length) {
    const node = stack.pop();
    order.push(node);
    const next = node.children.find(child => child.branch === node.branch);
    if (next) stack.push(next);
    for (let i = node.children.length - 1; i >= 0; i--) {
      if (node.children[i] !== next) stack.push(node.children[i]);
    }
  }
  return order;
}

// A gap means that visible checkpoints aren't parent and child,
// including on either side of a cursor inside a collapsed range.
function pathSegments(rows) {
  const segments = [];
  let prev, from, last;
  for (const [i, { node, members }] of rows.entries()) {
    if (members) continue;
    const end = i + .5;
    if (prev) {
      const gap = prev.id !== node.parent;
      if (!last || gap !== last.gap || prev.branch !== node.branch) {
        last = { start: from, end, gap };
        segments.push([node.branch, last]);
      }
      last.end = end;
    }
    prev = node;
    from = end;
  }
  return { lanes: segments, deepest: 0, height: rows.length };
}

function layout(rows, nodes) {
  const lanes = new Map();
  let deepest = 0;
  let height = 0;
  for (const { node, members } of rows) {
    if (members) continue;
    const center = height++ + .5;
    let lane = lanes.get(node.branch);
    if (!lane) {
      const from = lanes.get(nodes[node.parent]?.branch);
      const column = from ? from.column + 1 : 0;
      deepest = Math.max(deepest, column);
      lane = { column, start: center };
      lanes.set(node.branch, lane);
      if (from) from.end = center - 1;
    }
    lane.end = center;
  }
  return { lanes, deepest, height };
}

// The full source, diagnostic and values stay in the console and inspector.
export function excerpt(text) {
  return text.length <= 160 ? text : text.slice(0, 159) + "…";
}

const colors = [
  "var(--fork-color)",
  "var(--green)",
  "var(--blue)",
  "var(--rose)",
];
export const color = id =>
  id ? colors[(id - 1) % colors.length] : "var(--main-color)";
const svgNamespace = "http://www.w3.org/2000/svg";

export function createBranchMap(root, options) {
  let scroller = root;
  const {
    element,
    number,
    branchName,
    outcome,
    checkpointTitle,
    isHeading,
    restore,
    collapse,
  } = options;
  const list = element("div", "lineages");
  const tracks = document.createElementNS(svgNamespace, "svg");
  tracks.setAttribute("aria-hidden", "true");
  tracks.setAttribute("preserveAspectRatio", "none");
  list.append(tracks);
  scroller.append(list);
  let nodes = [];
  let tips = [];
  let rows = [];
  let outline = [];
  let runOf = [];
  let allRuns = [];
  let prefix, middle;
  let current;
  let selection;
  let tabStop;
  let busy = false;
  let path;
  let scope = null;
  let firstOwned;
  const ancestors = new Set();

  // In All steps, tips switch paths and shared ancestors rewind the active
  // path. In a single lineage, every restore keeps its inspected future.
  const isTip = node => tips[node.branch] === node;
  const targetPath = node =>
    scope ?? (ancestors.has(node) && !isTip(node) ? path : node.branch);

  function updateRow(node) {
    const row = rows[node.id];
    const { button, detail } = row;
    const parent = nodes[node.parent];
    const branch = targetPath(node);
    // Seeking into an older save can supply an inspection for either end
    // of this change. Appending a new turn needs no such recomputation.
    if (
      row.branch === undefined || row.current !== node.variables
      || row.previous !== parent?.variables
    ) {
      row.current = node.variables;
      row.previous = parent?.variables;
      detail.textContent = outcome(node);
    } else if (row.branch === branch) return;
    row.branch = branch;
    const labels = [
      "Restore " + branchName(branch) + ", checkpoint " + number(node.depth),
      row.action,
      detail.textContent,
    ];
    if (node.branch !== branch)
      labels.push("Saved on " + branchName(node.branch));
    if (parent && parent.branch !== node.branch)
      labels.push(
        "Shared with " + branchName(parent.branch) + " at checkpoint "
          + number(parent.depth),
      );
    button.ariaLabel = labels.filter(Boolean).join(". ");
    button.title = button.ariaLabel;
  }

  function makeRow(node) {
    const button = element("button", "checkpoint-row");
    button.dataset.checkpoint = node.id;
    button.tabIndex = -1;
    const caption = element("span", "map-caption");
    const headline = element("span", "map-headline");
    const action = excerpt(checkpointTitle(node));
    const title = element(
      "bdi",
      "",
      node.action ? excerpt(node.action) : action,
    );
    const badge = element("span", "map-tip", branchName(node.branch));
    headline.append(title, badge);
    const detail = element("code", node.output?.diagnostic ? "error" : "");
    caption.append(headline, detail);
    button.append(element("span", "map-number", number(node.depth)), caption);
    button.onclick = () => {
      if (!busy) restore(node, targetPath(node));
    };
    return { button, node, action, badge, detail };
  }

  function makeFold(node, label) {
    const button = element("button", label ? "map-fold step-fold" : "map-fold");
    button.dataset.fold = node.id;
    button.tabIndex = -1;
    const range = element("span", "map-number");
    button.append(element("span", "map-chevron"));
    if (label) button.append(element("span", "", label));
    button.append(range);
    const fold = { node, button, range, standalone: !!label, open: false };
    button.onclick = () => toggle(fold);
    return fold;
  }

  function describe(fold) {
    const { open, button, node, members, range, summary, destination } = fold;
    button.ariaExpanded = String(open);
    button.title = button.ariaLabel = (open ? "Hide " : "Show ")
      + (fold === prefix
        ? "earlier steps"
        : members.length + " steps on " + branchName(node.branch))
      + ", checkpoints " + range.textContent + " before “" + destination + "”"
      + (summary ? ". " + summary : "");
  }

  function toggle(fold) {
    const top = fold.button.getBoundingClientRect().top;
    fold.open = !fold.open;
    describe(fold);
    render();
    // Keep the disclosure under the pointer even if the cursor is far away.
    scroller.scrollTop += fold.button.getBoundingClientRect().top - top;
    trackSelection(false);
  }

  const rowFor = (node) => rows[node.id] ??= makeRow(node);

  // Keep both the fork and the first action on each path. Those actions
  // distinguish the paths even when their final titles are identical.
  function canFold(node) {
    return nodes[node.parent]?.children.length === 1
      && nodes[node.parent].branch === node.branch
      && node.children.length === 1 && !isTip(node)
      && !node.output?.diagnostic && !isHeading(node);
  }

  function draw(history, leaves, inspected = null) {
    if (history[0] !== nodes[0]) {
      list.replaceChildren(tracks);
      rows = [];
      allRuns = [];
      prefix = middle = undefined;
      tabStop = selection = current = undefined;
    }
    nodes = history;
    tips = leaves;
    path = undefined;
    outline = [];
    if (scope !== inspected) {
      setTabStop(null);
      root.scrollTop = 0;
      prefix = middle = undefined;
    }
    scope = inspected;
    firstOwned = undefined;
    if (scope !== null) {
      const order = [];
      for (let n = tips[scope]; n; n = nodes[n.parent]) {
        order.push(n);
        if (n.branch === scope) firstOwned = n;
      }
      order.reverse();
      const start = firstOwned?.depth ? firstOwned.depth - 1 : 0;
      runOf = [];
      function range(fold, lo, hi) {
        fold.members = order.slice(lo, hi);
        for (const node of fold.members) runOf[node.id] = fold;
        fold.range.textContent = number(lo)
          + (hi > lo + 1 ? "–" + number(hi - 1) : "");
        fold.destination = excerpt(checkpointTitle(order[hi]));
        describe(fold);
        outline.push(fold);
      }
      if (start) {
        prefix ??= makeFold(order[0], "Earlier steps");
        range(prefix, 0, start);
      }
      // Leave the fork point and tip visible without pushing siblings
      // off the map. render() also shows the cursor inside a closed fold.
      const shortPath = 12, edge = 3;
      for (let i = start; i < order.length; i++) {
        if (order.length - start > shortPath && i === start + edge) {
          middle ??= makeFold(order[i], "Steps");
          middle.button.classList.add("middle-steps");
          range(middle, i, order.length - edge);
          i = order.length - edge;
        }
        outline.push(rowFor(order[i]));
      }
      return;
    }
    runOf = allRuns;
    const order = traversal(nodes);
    let i = 0;
    while (i < order.length) {
      const start = i;
      const node = order[i++];
      if (canFold(node)) {
        while (i < order.length && canFold(order[i])) i++;
      }
      const count = i - start;
      if (count === 1) {
        runOf[node.id] = undefined;
        outline.push(rowFor(node));
        continue;
      }

      // Keep other lineages' expansions when switching detail views. If a
      // run splits, both pieces inherit its previous expansion.
      const old = runOf[node.id];
      const fold = old?.node === node ? old : makeFold(node);
      if (old) fold.open = old.open;
      fold.members = order.slice(start, i);
      for (const member of fold.members) runOf[member.id] = fold;
      const first = excerpt(node.action || checkpointTitle(node));
      const repeated = fold.members.every(n =>
        n.source === node.source && n.action === node.action
      );
      fold.summary = first + (repeated
        ? " ×" + count
        : " + " + (count - 1) + " more");
      fold.range.textContent = number(node.depth) + "–"
        + number(order[i - 1].depth);
      fold.destination = excerpt(checkpointTitle(order[i]));
      describe(fold);
      outline.push(fold);
    }
  }

  function folded(node) {
    const fold = runOf[node?.id];
    return fold && !fold.open ? fold : null;
  }

  function stroke(d, ink) {
    const line = document.createElementNS(svgNamespace, "path");
    line.setAttribute("d", d);
    line.setAttribute("stroke", ink);
    tracks.append(line);
    return line;
  }

  function render() {
    const visible = [];
    for (const row of outline) {
      visible.push(row);
      if (row.open) {
        for (const node of row.members) visible.push(rowFor(node));
      } else if (row === runOf[current?.id]) visible.push(rowFor(current));
    }
    const straight = scope !== null;
    const { lanes, deepest, height } = straight
      ? pathSegments(visible)
      : layout(visible, nodes);
    const inset = 12;
    const gap = Math.min(14, 84 / Math.max(1, deepest));
    const x = column => inset + column * gap;
    const width = inset * 2 + deepest * gap;
    list.style.setProperty("--track-width", width + "px");
    tracks.setAttribute("viewBox", `0 0 ${width} ${height}`);
    tracks.replaceChildren();
    for (const [id, { column, start, end, gap: skipped }] of lanes) {
      const d = column
        ? `M${x(column - 1)} ${start - 1} c0 .5 ${gap} .5 ${gap} 1`
        : `M${inset} ${start}`;
      const path = stroke(d + " V" + end, color(id));
      if (skipped) path.setAttribute("stroke-dasharray", "1 5");
    }
    // Remove folded steps first so controls that remain keep keyboard focus.
    const keep = new Set(visible.map(row => row.button));
    for (const button of list.querySelectorAll("button")) {
      if (!keep.has(button)) button.remove();
    }
    let prev = tracks;
    let y = 1;
    for (const row of visible) {
      const { node, button } = row;
      button.style.gridRow = y;
      if (row.standalone) y++;
      if (!row.members) {
        y++;
        updateRow(node);
        // Label each color where the lineage crosses onto a new branch.
        row.badge.textContent = (node.id === firstOwned?.parent ? "From " : "")
          + branchName(node.branch);
        row.badge.hidden = scope === null
          ? !isTip(node)
          : node.branch === scope || (node.id !== firstOwned?.parent
            && nodes[node.parent]?.branch === node.branch);
        if (isTip(node)) button.dataset.branch = node.branch;
        else delete button.dataset.branch;
      }
      button.classList.toggle("on-path", ancestors.has(node));
      if (!row.standalone) {
        button.style.setProperty(
          "--track-x",
          x(straight ? 0 : lanes.get(node.branch).column) + "px",
        );
        button.style.setProperty("--track-color", color(node.branch));
      }
      if (prev.nextSibling !== button) prev.after(button);
      prev = button;
    }
  }

  let paneHeight = 0;
  let listHeight = 0;
  let selectionVisible = false;
  function trackSelection(reveal) {
    paneHeight = scroller.clientHeight;
    listHeight = list.clientHeight;
    const target = selection ?? tabStop;
    if (!target || !paneHeight) {
      selectionVisible = false;
      return;
    }
    const row = target.getBoundingClientRect();
    const top = scroller.getBoundingClientRect().top;
    const bottom = top + paneHeight;
    selectionVisible = reveal || (row.top < bottom && row.bottom > top);
    if (!reveal) return;
    // If less than one row fits, keep the checkpoint dot in view.
    if (row.height > paneHeight)
      scroller.scrollTop += (row.top + row.bottom - top - bottom) / 2;
    else if (row.top < top) scroller.scrollTop += row.top - top;
    else if (row.bottom > bottom) scroller.scrollTop += row.bottom - bottom;
  }

  // Follow a visible selection when the pane or row heights change. A
  // resize-induced scroll mustn't look like the user scrolled away.
  function scrolled() {
    if (
      paneHeight === scroller.clientHeight && listHeight === list.clientHeight
    )
      trackSelection(false);
  }
  scroller.addEventListener("scroll", scrolled);
  const resize = new ResizeObserver(() => trackSelection(selectionVisible));
  resize.observe(scroller);
  resize.observe(list);

  function setTabStop(button) {
    if (tabStop) tabStop.tabIndex = -1;
    tabStop = button;
    if (button) button.tabIndex = 0;
  }

  function show(live, liveBranch, reveal = true) {
    const viewport = root.closest(".overview-scroll") ?? root;
    if (viewport !== scroller) {
      resize.unobserve(scroller);
      scroller.removeEventListener("scroll", scrolled);
      scroller = viewport;
      resize.observe(scroller);
      scroller.addEventListener("scroll", scrolled);
    }
    const branch = scope ?? liveBranch;
    const node = branch === liveBranch ? live : null;
    const redraw = path !== branch || (current !== node
      && (folded(node) || folded(current)));
    if (scope !== null && current === node) reveal = false;
    current = node;
    if (path !== branch) {
      path = branch;
      ancestors.clear();
      for (let n = tips[path]; n; n = nodes[n.parent]) ancestors.add(n);
    }
    if (redraw) render();
    else if (node) {
      updateRow(node);
      for (const child of node.children) {
        if (rows[child.id]) updateRow(child);
      }
    }
    if (selection) selection.ariaCurrent = null;
    selection = node && rows[node.id].button;
    if (selection) {
      selection.ariaCurrent = "step";
      setTabStop(selection);
      trackSelection(reveal);
    } else if (!list.contains(tabStop)) {
      setTabStop(rows[firstOwned?.id]?.button);
      trackSelection(reveal);
    }
  }

  function focus() {
    setTabStop(selection ?? rows[firstOwned?.id]?.button);
    tabStop?.focus({ preventScroll: true });
    trackSelection(true);
  }

  list.onfocusin = event => {
    if (event.target.matches("button")) setTabStop(event.target);
  };
  function reach(node) {
    if (!node) return;
    const fold = folded(node);
    if (fold && node !== current) toggle(fold);
    return rows[node.id].button;
  }
  list.onkeydown = event => {
    if (event.altKey || event.ctrlKey || event.metaKey) return;
    const button = event.target;
    const fold = runOf[button.dataset.fold];
    const node = fold?.node ?? nodes[button.dataset.checkpoint];
    if (!node) return;
    let target;
    switch (event.key) {
      case "Home":
        target = tracks.nextElementSibling;
        break;
      case "End":
        target = list.lastElementChild;
        break;
      case "ArrowUp":
        target = button.previousElementSibling;
        break;
      case "ArrowDown":
        target = button.nextElementSibling;
        break;
      case "ArrowLeft":
        if (fold?.open) toggle(fold);
        else if (node.parent == null && scope !== null) collapse();
        else target = reach(nodes[node.parent]);
        break;
      case "ArrowRight": {
        const child = node.children.find(n => ancestors.has(n))
          ?? (scope === null ? node.children[0] : null);
        if (fold && !fold.open) toggle(fold);
        else target = reach(fold ? node : child);
        break;
      }
      default:
        return;
    }
    event.preventDefault();
    if (target !== tracks) target?.focus();
  };

  function setBusy(value) {
    busy = value;
    root.ariaDisabled = String(value);
  }

  return { draw, show, focus, setBusy, targetPath };
}
