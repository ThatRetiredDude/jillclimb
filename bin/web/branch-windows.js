import { color } from "./branch-map.js?v=BUILD";
import { tileBranches } from "./branch-layout.js?v=BUILD";
import { inspectionCurrent } from "./checkpoint.js?v=BUILD";
import { createGuestWindow } from "./guest-window.js?v=BUILD";
import { replPrompt } from "./repl-prompt.js?v=BUILD";

export function createBranchWindows(options) {
  const {
    get,
    element,
    number,
    branchName,
    at,
    parent,
    post,
    cell,
    variables,
    title,
    outcome,
    follow,
    running,
    lockButton,
  } = options;
  const gallery = get("saved-windows"), grid = get("window-frames");
  const together = get("scrub-together");
  const first = get("first-difference"), tips = get("branch-tips");
  // A session key stays with the editor when a historical run creates
  // a new branch, even if the pane was closed during evaluation.
  const sessions = new Map(), branches = new Map(), open = new Set();
  let serial = 0, split, inspecting = false;
  const splitInputs = new Map();

  const main = gallery.parentElement, bar = gallery.querySelector(".saved-bar");
  const tabs = get("workspace-tabs"), tiles = get("workspace-tiles");
  const mainTab = get("workspace-main"), fork = get("fork-here");
  mainTab.style.setProperty("--track-color", color(0));
  const slots = ["stage", "input"].map(get);
  let active, editor, candidate, destination;
  const comparing = () => main.classList.contains("comparing");
  const session = id => branches.get(id) ?? frame(id);
  const labelOf = f => f.candidate ? "New fork" : branchName(f.id);
  const canTile = () => open.size > 1 || !!candidate;

  // Move the actual field and shadow tree. A view change must preserve
  // drafts, selection, guest control identity and any pending gestures.
  function mount(f) {
    if (editor === f) return;
    if (editor) {
      for (const [i, key] of ["stage", "input"].entries()) {
        editor[key].removeAttribute("id");
        editor[key].replaceWith(slots[i]);
        editor.home[key].after(editor[key]);
      }
      editor.stage.hidden = false;
      editor.input.rows = 2;
      editor.input.ariaLabel = "JavaScript for " + labelOf(editor);
      editor.guest.listen();
    }
    editor = f;
    if (!f) return;
    for (const [i, key] of ["stage", "input"].entries()) {
      f[key].id = key;
      slots[i].replaceWith(f[key]);
    }
    f.stage.hidden = get("window-toggle").ariaExpanded === "false";
    f.input.rows = 1;
    f.input.ariaLabel = "JavaScript input";
    f.guest.listen(document);
    f.awake = true;
  }
  function bookmark(f) {
    if (f.candidate) f = session(f.id);
    const cursor = f.pending ? {} : { index: f.step.id, branch: f.id };
    post({ type: "focus", session: f.key, ...cursor });
  }
  function refresh(append = false) {
    if (!active) return;
    const next = comparing() ? tiles : active.tab ?? mainTab;
    if (destination !== next) {
      if (destination) destination.ariaCurrent = null;
      destination = next;
      destination.ariaCurrent = "true";
    }
    options.changed(active, append);
  }
  function activate(f, save = true) {
    const old = active;
    old?.figure.classList.remove("active");
    f.figure.classList.add("active");
    active = f;
    mount(comparing() ? undefined : f);
    if (save) bookmark(f);
    if (old && !open.has(old) && old !== f) park(old);
    refresh();
    draw(f);
  }
  function solo(f, reveal = true) {
    main.classList.remove("comparing");
    activate(f, f !== active);
    if (reveal) options.revealEditor();
  }
  function compare(f = candidate ?? active, reveal = true) {
    if (!canTile()) return;
    if (!open.has(f)) f = open.values().next().value;
    main.classList.add("comparing");
    activate(f, f !== active);
    layout();
    if (reveal) {
      options.revealEditor();
      f.figure.scrollIntoView({ block: "nearest" });
    }
  }
  function select(node, id, { init } = {}) {
    const f = session(id);
    if (!f.pending) {
      f.step = node;
      f.problem = f.notice = undefined;
    }
    if ((id !== 0 || comparing()) && !open.has(f)) options.include(id);
    activate(f);
    mark();
    if (init) mainTab.disabled = false;
    else {
      options.revealEditor();
      if (comparing()) f.figure.scrollIntoView({ block: "nearest" });
    }
  }
  mainTab.onclick = () => solo(session(0));
  tiles.onclick = () => compare();
  function forkBeside(f) {
    if (!f || candidate) return;
    candidate = frame(f.id, true);
    candidate.step = f.step;
    options.include(f.id);
    compare(candidate);
    candidate.tabs.querySelector("[aria-selected=true]").focus();
  }
  fork.onclick = () => forkBeside(active);
  let lastBounds;
  const size = new ResizeObserver(() => layout());
  for (const el of [main, gallery, bar]) size.observe(el);

  // Choose where extra space goes only when the selection or available
  // rectangle changes. A new checkpoint should never move a live control.
  function layout(selectionChanged = false) {
    if (selectionChanged) lastBounds = undefined;
    const width = grid.clientWidth;
    if (!width || !open.size) return;
    const barHeight = bar.offsetHeight;
    const height = Math.max(0, main.clientHeight - barHeight);
    const minHeight = parseFloat(
      getComputedStyle(grid.firstElementChild).minHeight,
    );
    const minWidth = 20
      * parseFloat(getComputedStyle(document.documentElement).fontSize);
    const bounds = [width, height, minWidth, minHeight, barHeight].join(",");
    if (bounds === lastBounds) return;
    lastBounds = bounds;
    document.documentElement.style.setProperty(
      "--comparison-bar-height",
      barHeight + "px",
    );

    const rows = [], group = [];
    let offset = 1;
    function place(f, row, span, left, right) {
      const style = f.figure.style;
      style.gridRow = (offset + row) + " / span " + span;
      style.setProperty("--left", left + "%");
      style.setProperty("--right", right + "%");
    }
    function flush() {
      if (!group.length) return;
      const ends = group.map(f => at(f.id, Infinity));
      const plan = tileBranches(ends, width, height, minWidth, minHeight);
      const unit = 100 / plan.columns;
      for (const [i, t] of plan.tiles.entries())
        place(
          group[i],
          t.row,
          t.rowSpan,
          unit * t.column,
          unit * (plan.columns - t.column - t.columnSpan),
        );
      rows.push(`repeat(${plan.rows}, minmax(${minHeight - 1}px, 1fr))`);
      offset += plan.rows;
      group.length = 0;
    }
    for (const f of open) {
      if (f.resize.ariaExpanded === "true") {
        flush();
        place(f, 0, 1, 0, 0);
        rows.push(Math.max(height, 380) + "px");
        offset++;
      } else group.push(f);
    }
    flush();
    grid.style.gridTemplateRows = rows.join(" ");
  }

  // Instantiate big guest trees only when they come into view. Keep
  // mounted controls stable while the reader works in another pane.
  const observer = new IntersectionObserver(entries => {
    for (const { target, isIntersecting } of entries) {
      const f = sessions.get(target.dataset.session);
      if (!isIntersecting || !open.has(f)) continue;
      if (!f.awake) {
        f.awake = true;
        draw(f);
      }
      if (f.reveal) bottom(f);
    }
  }, { rootMargin: "300px" });

  function name(f) {
    const label = labelOf(f);
    if (!f.candidate && f.id !== 0) {
      f.tab ??= element("button");
      f.tab.textContent = label;
      f.tab.title = "Show " + label + " where you left it";
      f.tab.setAttribute("aria-controls", "window");
      f.tab.style.setProperty("--track-color", color(f.id));
      f.tab.onclick = () => solo(f);
    }
    f.figure.style.setProperty("--track-color", color(f.id));
    f.figure.ariaLabel = f.name.textContent = label;
    f.stage.ariaLabel = label + " window";
    f.slider.ariaLabel = "Checkpoint for " + label;
    if (editor !== f) f.input.ariaLabel = "JavaScript for " + label;
    f.discard.hidden = !f.candidate;
    f.prev.hidden = f.next.hidden = f.fork.hidden = f.candidate;
    f.prev.title = f.prev.ariaLabel = "Previous step on " + label;
    f.next.title = f.next.ariaLabel = "Next step on " + label;
    f.latest.title = f.latest.ariaLabel = "Latest step on " + label;
    f.fork.ariaLabel = "Fork in new pane from " + label;
    f.log.ariaLabel = label + " history";
    f.tabs.ariaLabel = label + " view";
    f.note.firstElementChild.ariaLabel = label + " status";
    labelSize(f);
  }
  function labelSize(f) {
    const large = f.figure.classList.contains("expanded");
    f.resize.title =
      f.resize.ariaLabel =
        (large ? "Restore tile size for " : "Enlarge tile for ")
        + labelOf(f);
    f.resize.ariaExpanded = String(large);
  }

  function frame(id, candidate = false) {
    const figure = get("branch-repl").content.firstElementChild.cloneNode(true);
    const find = s => figure.querySelector(s);
    const f = {
      id,
      candidate,
      discard: find(".discard-draft"),
      prev: find(".pane-prev"),
      next: find(".pane-next"),
      latest: find(".pane-latest"),
      fork: find(".pane-fork"),
      home: {},
      key: figure.dataset.session = String(++serial),
      figure,
      step: at(id, Infinity),
      name: find(".pair-name"),
      stage: find(".session-stage"),
      slider: find("input"),
      point: find(".frame-point"),
      readout: find(".frame-difference"),
      resize: find(".expand-frame"),
      input: find("textarea"),
      run: find("form button"),
      note: find(".session-note"),
      log: find(".session-log"),
      vars: find(".session-vars"),
      tabs: find(".session-tabs"),
      console: find(".session-console"),
      stop: find(".session-note button"),
    };
    for (const key of ["stage", "input"])
      f[key].before(f.home[key] = document.createComment(key));
    figure.addEventListener("focusin", () => {
      if (f !== active && comparing()) activate(f);
    });
    f.discard.onclick = () => {
      if (f.input.value || f.guest.dirtyField())
        options.confirmDiscard(
          "Discard this fork and its edits?",
          "Discard fork",
          cancelCandidate,
        );
      else cancelCandidate();
    };
    f.prev.onclick = () => align(f.step.depth - 1, [f]);
    f.next.onclick = () => align(f.step.depth + 1, [f]);
    f.latest.onclick = () => {
      // Latest disappears at the tip. Keep keyboard focus in this history.
      f.slider.focus({ preventScroll: true });
      align(Infinity, [f]);
    };
    f.fork.onclick = () => forkBeside(f);
    const busy = () => f.pending;
    f.guest = createGuestWindow(f.stage, {
      element,
      root: figure,
      owns: el => editor === f ? !gallery.contains(el) : figure.contains(el),
      afterRestore: control =>
        editor === f ? options.afterRestore(control) : undefined,
      busy,
      browses: el =>
        editor === f
          ? options.browses(el)
          : !el.closest(".session-prompt") && figure.contains(el)
            && !f.stage.contains(el),
      send: m => send(f, m),
      empty: "Try <h1>Hello</h1> in the console.",
    });
    f.prompt = replPrompt(f.input, {
      busy,
      changed: () => {
        if (editor === f) get("edit-jsx").disabled = !!f.input.value;
      },
      depth: () => f.step.depth,
      source: d => at(f.id, d).source,
    });
    f.submit = f.input.form.onsubmit = event => {
      event.preventDefault();
      if (f.pending === "run") send(f, { type: "cancel" });
      else if (!f.pending && f.input.value.trim())
        send(f, { type: "run", source: f.input.value });
    };
    f.slider.oninput = () => {
      if (f.pending) return draw(f);
      const d = f.slider.valueAsNumber - 1;
      align(d, together.checked ? open : [f], false);
    };
    f.slider.onchange = () => {
      if (!f.pending) activate(f);
    };
    f.resize.onclick = () => {
      figure.classList.toggle("expanded");
      labelSize(f);
      layout(true);
      figure.scrollIntoView({ block: "nearest" });
    };
    views(f);
    f.stop.onclick = () => send(f, { type: "cancel" });
    f.earlier = element("button", "earlier-steps", "Earlier steps");
    f.earlier.onclick = () => {
      const anchor = f.earlier.nextSibling;
      const y = anchor.getBoundingClientRect().top;
      prepend(f);
      f.log.scrollTop += anchor.getBoundingClientRect().top - y;
    };
    sessions.set(f.key, f);
    if (!candidate) branches.set(id, f);
    name(f);
    return f;
  }

  function views(f) {
    const tabs = [...f.tabs.children];
    const pages = f.figure.querySelectorAll("[role=tabpanel]");
    for (const [i, tab] of tabs.entries()) {
      const id = "session-" + f.key + "-" + i;
      tab.id = id + "-tab";
      pages[i].id = id;
      tab.setAttribute("aria-controls", id);
      pages[i].setAttribute("aria-labelledby", tab.id);
      tab.onclick = () => select(i);
    }
    function select(index) {
      // Focus the tab before hiding a field, so switching views won't
      // blur-commit an unfinished edit in that guest.
      tabs[index].focus({ preventScroll: true });
      tabs.forEach((tab, i) => {
        tab.tabIndex = i === index ? 0 : -1;
        tab.ariaSelected = String(i === index);
        pages[i].hidden = i !== index;
      });
      if (!f.vars.hidden) inspector(f);
      if (!f.console.hidden) transcript(f);
      status(f);
    }
    f.tabs.onkeydown = e => {
      if (e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) return;
      let i = tabs.indexOf(e.target);
      const n = tabs.length;
      switch (e.key) {
        case "ArrowLeft":
          i = (i + n - 1) % n;
          break;
        case "ArrowRight":
          i = (i + 1) % n;
          break;
        case "Home":
          i = 0;
          break;
        case "End":
          i = n - 1;
          break;
        default:
          return;
      }
      e.preventDefault();
      select(i);
    };
  }

  function bottom(f) {
    f.log.scrollTop = f.log.scrollHeight;
    f.reveal = !f.log.clientHeight;
  }
  function entry(f, step) {
    return cell(step, d => align(d, [f]), true);
  }
  function prepend(f) {
    for (let i = 0; i < 16 && f.older; i++) {
      f.earlier.after(entry(f, f.older));
      f.older = parent(f.older);
    }
    f.earlier.hidden = !f.older;
  }
  function inspector(f) {
    if (f.inspected !== f.step || f.values !== f.step.variables) {
      variables(f.vars, f.step);
      f.inspected = f.step;
      f.values = f.step.variables;
    }
  }
  function transcript(f) {
    if (f.logged !== f.step) {
      if (f.logged && f.logged === parent(f.step)) {
        f.log.lastChild.firstChild.ariaCurrent = null;
        f.log.append(entry(f, f.step));
      } else {
        f.log.replaceChildren(f.earlier);
        f.older = f.step;
        prepend(f);
      }
      f.logged = f.step;
      f.log.lastChild.firstChild.ariaCurrent = "step";
      f.reveal = true;
    }
    if (f.reveal) bottom(f);
  }
  // Describe the displayed checkpoint. Only the split needs labels
  // disambiguated against inputs in the other panes.
  function describe({ readout, step, id, candidate }) {
    readout.hidden = !inspecting || candidate;
    if (readout.hidden) return;
    const here = split !== undefined && step === at(id, split);
    const label = here ? splitInputs.get(id) : undefined;
    let action = label === null
      ? "No step " + number(split)
      : label ?? title(step);
    if (step.branch !== id && label !== null)
      action += " · via " + branchName(step.branch);
    const effect = label === null ? "" : outcome(step);
    readout.classList.toggle("at-split", here);
    if (
      action !== readout.firstElementChild.textContent
      || effect !== readout.lastElementChild.textContent
    ) {
      readout.firstElementChild.textContent = action;
      readout.lastElementChild.textContent = effect;
      readout.lastElementChild.hidden = !effect;
      readout.scrollLeft = 0;
    }
  }
  function draw(f, force = false) {
    const { step } = f;
    if (
      f.awake
      && (f.guestPreview || force || f.shown !== step || f.view !== step.view)
    ) {
      f.guest.render(step);
      f.guestPreview = false;
      if (f.shown !== step) f.prompt.reset();
      if (!f.console.hidden) transcript(f);
      f.shown = step;
      f.view = step.view;
      // Older timelines can lack an inspection of an otherwise
      // restorable snapshot. Ask for it once without moving Main.
      if (
        (!inspectionCurrent(step) || step.view == null)
        && !f.pending && f.asked !== step
      ) {
        f.asked = step;
        send(f, { type: "seek" });
      }
    }
    if (f.awake && !f.vars.hidden) inspector(f);
    const tip = at(f.id, Infinity);
    const past = f.candidate || step !== tip;
    f.point.textContent = (f.candidate
      ? "Draft from " + branchName(step.branch) + " · "
      : past
      ? "Next input forks · "
        + (step.branch !== f.id ? branchName(step.branch) + " " : "")
      : "Tip · ")
      + number(step.depth);
    f.figure.classList.toggle("draft-fork", f.candidate);
    if (f.candidate)
      f.figure.style.setProperty("--track-color", color(options.nextBranch()));
    f.slider.hidden = f.candidate;
    describe(f);
    f.slider.max = tip.depth + 1;
    f.slider.value = step.depth + 1;
    f.slider.ariaValueText = "Step " + number(step.depth) + " of "
      + f.slider.max + ", " + title(step)
      + (step.branch !== f.id ? " · via " + branchName(step.branch) : "");
    f.input.readOnly = !!f.pending;
    f.slider.ariaDisabled = String(!!f.pending);
    lockButton(f.discard, !!f.pending);
    lockButton(f.prev, !!f.pending, step.depth === 0);
    lockButton(f.next, !!f.pending, !past);
    f.latest.hidden = !past || f.candidate;
    lockButton(f.latest, !!f.pending);
    f.fork.disabled = !!candidate;
    f.fork.title = candidate
      ? "Commit or discard the open draft first"
      : "Try a fork beside " + labelOf(f);
    f.run.textContent = f.pending === "run"
      ? "Stop"
      : past
      ? "Fork & run"
      : "Run";
    f.run.disabled = !!f.pending && f.pending !== "run";
    f.run.classList.toggle("stop", f.pending === "run");
    f.run.title = f.pending === "run"
      ? "Stop this computation"
      : past
      ? "Run and create a fork"
      : "Run in " + branchName(f.id);
    f.guest.setBusy();
    // Leave Stop and the live status available while this REPL runs.
    f.stage.ariaBusy = f.log.ariaBusy = f.vars.ariaBusy = String(!!f.pending);
    status(f);
  }
  function status(f) {
    const diagnostic = f.console.hidden && f.step.output?.diagnostic;
    const rejected = f.step.output?.unhandled === true;
    let message = f.pending === "run"
      ? "Running…"
      : f.pending === "cancel"
      ? "Stopping…"
      : f.pending
      ? "Restoring…"
      : f.problem || (diagnostic && diagnostic.split("\n", 1)[0]) || f.notice
        || "";
    if (!f.pending && rejected)
      message = [message, "unhandled promise rejection at this checkpoint"]
        .filter(Boolean).join(" · ");
    f.note.classList.toggle(
      "error",
      !f.pending && !!(f.problem || diagnostic || rejected),
    );
    const text = f.note.firstElementChild;
    if (text.textContent !== message) text.textContent = message;
    const moveFocus = f.pending !== "run" && document.activeElement === f.stop;
    f.stop.hidden = f.pending !== "run" || !f.console.hidden;
    if (moveFocus)
      f.tabs.querySelector("[aria-selected=true]").focus({
        preventScroll: true,
      });
  }
  function align(d, panes = open, save = true) {
    for (const f of panes) {
      if (f.candidate || f.pending) continue;
      f.step = at(f.id, d);
      f.problem = f.notice = undefined;
      if (active === f && save) bookmark(f);
      draw(f);
    }
    refresh();
    mark();
  }
  function mark() {
    const fs = [...open].filter(f => !f.candidate);
    const busy = fs.some(f => f.pending);
    lockButton(tips, busy, !fs.length);
    lockButton(first, busy, split === undefined);
    first.ariaPressed = String(
      inspecting && split !== undefined
        && fs.every(f => f.step === at(f.id, split)),
    );
    tips.ariaPressed = String(
      first.ariaPressed !== "true"
        && fs.every(f => f.step === at(f.id, Infinity)),
    );
  }
  tips.onclick = () => {
    inspecting = false;
    align(Infinity);
  };
  first.onclick = () => {
    inspecting = true;
    align(split);
  };

  function send(f, m) {
    if (m.type !== "seek" && active !== f) activate(f);
    f.pending = m.type;
    f.request = post({
      ...m,
      session: f.key,
      index: f.step.id,
      branch: f.id,
      fork: f.candidate,
    });
    if (!f.candidate) running(f.id, true);
    if (active === f) refresh();
    draw(f);
    mark();
  }
  function receive(m) {
    const f = sessions.get(m.session);
    if (!f) return;
    const current = m.request === f.request;
    if (!current && !m.appended) return;
    const stopped = f.pending === "cancel";
    f.problem = m.message || m.warning;
    f.notice = f.problem;
    let created = false;
    if (m.appended) {
      const tip = at(m.branch, Infinity);
      if (!f.guest.target) f.input.value = "";
      if (m.branch !== f.id) {
        const from = parent(tip);
        f.notice ||= branchName(m.branch) + " forked from "
          + branchName(from.branch) + " at "
          + number(from.depth);
        if (f.candidate) {
          candidate = undefined;
          f.candidate = false;
        } else {
          running(f.id, false);
          follow(f.id, m.branch, active === f && !f.guest.restoring);
          branches.delete(f.id);
          // The running editor follows the child. Leave the original
          // lineage's cursor at the step that was on screen.
          session(f.id).step = f.step;
        }
        created = true;
        branches.set(f.id = m.branch, f);
        name(f);
      }
      f.step = tip;
    }
    // A commit can win the race with Stop. Apply it, but don't run
    // queued gestures after Stop, or unlock before the acknowledgment.
    if (current) {
      f.pending = null;
      if (!f.candidate) running(f.id, false);
      if (stopped && !f.problem)
        f.notice = m.cancelled
          ? "Stopped at step " + number(f.step.depth)
          : "Finished before Stop";
    }
    // Follow a visible fork, but don't reopen a REPL its user hid mid-run.
    if (created && (active === f || open.has(f))) {
      if (active === f) bookmark(f);
      options.include(f.id);
    }
    refresh(m.appended && active === f);
    draw(f, true);
    mark();
    if (!current) return;
    if (
      document.activeElement === f.run
      || (editor === f && document.activeElement === get("run"))
    )
      f.input.focus({ preventScroll: true });
    f.guest.complete(
      m.appended && !stopped && (open.has(f) || f === editor) ? m.turn : null,
    );
    if (!open.has(f)) park(f);
  }

  function park(f) {
    if (f.pending || active === f || f.guest.dirtyField()) return;
    // Leave enough local state to return to this prompt and point.
    f.guest.render(null);
    f.vars.replaceChildren();
    f.log.replaceChildren();
    f.logged = f.inspected = f.values = undefined;
    f.awake = false;
    f.shown = undefined;
    if (f.request) post({ type: "close", session: f.key });
  }
  function show(ids, diff, openedId) {
    let changed = false;
    const hadActive = open.has(active);
    gallery.hidden = !ids.length && !candidate;
    const picks = new Set(ids);
    for (const f of open)
      if (!picks.has(f.id) && !f.candidate) {
        observer.unobserve(f.figure);
        open.delete(f);
        park(f);
        f.figure.remove();
        f.tab?.remove();
        changed = true;
      }
    const groups = diff?.groups ?? [];
    const moves = groups.filter(g => g.label !== null).length;
    splitInputs.clear();
    for (const { label, members } of groups)
      for (const { branch } of members) splitInputs.set(branch, label);
    split = moves ? diff.shared.depth + diff.matched + 1 : undefined;
    bar.hidden = ids.length < 2;
    if (bar.hidden) inspecting = false;
    else if (diff) {
      const step = number(split ?? diff.shared.depth + diff.matched);
      first.firstElementChild.textContent = (moves > 1
        ? "First different input · "
        : moves
        ? "First extra step · "
        : "Inputs match through ") + step;
      first.title = moves ? "Show step " + step + " in each pane" : "";
    }
    const panes = ids.map(session);
    if (candidate) panes.push(candidate);
    for (const f of panes) {
      // Append new panes without moving a focused prompt or field.
      if (!open.has(f)) {
        open.add(f);
        changed = true;
        grid.append(f.figure);
        observer.observe(f.figure);
      }
      if (f.tab && f.tab.parentElement !== tabs) tabs.append(f.tab);
      draw(f);
    }
    tiles.hidden = !canTile();
    const label = "Tiles · " + open.size + (candidate ? " · draft" : "");
    tiles.dataset.draft = String(!!candidate);
    if (tiles.lastElementChild.textContent !== label)
      tiles.lastElementChild.textContent = label;
    fork.title = candidate
      ? "You have an open draft in Tiles"
      : "Try a fork beside this REPL";
    mark();
    if (changed) layout(true);
    // Adding a REPL shows it. Removing one only changes the layout
    // when the current view no longer exists in the remaining set.
    if (openedId !== undefined) {
      const f = session(openedId);
      if (canTile()) compare(f, false);
      else solo(f, false);
    } else if (changed && candidate && !ids.length) {
      compare(candidate, false);
    } else if (comparing()) {
      if (!canTile()) solo(panes[0] ?? session(0), false);
      else if (!open.has(active)) compare(panes[0], false);
    } else if (hadActive && !open.has(active) && active.id !== 0) {
      solo(session(0), false);
    }
  }

  function cancelCandidate() {
    const f = candidate;
    candidate = undefined;
    observer.unobserve(f.figure);
    open.delete(f);
    sessions.delete(f.key);
    f.figure.remove();
    const origin = session(f.id);
    const [remaining] = open;
    const next = open.has(origin) ? origin : remaining ?? session(0);
    if (canTile()) compare(next, false);
    else solo(next, false);
    post({ type: "close", session: f.key });
    layout(true);
    options.draftChanged();
    (comparing() ? tiles : fork).focus();
  }

  function reset() {
    mount();
    main.classList.remove("comparing");
    candidate = active = undefined;
    inspecting = false;
    splitInputs.clear();
    observer.disconnect();
    sessions.clear();
    branches.clear();
    open.clear();
    together.checked = false;
    grid.replaceChildren();
    tabs.replaceChildren();
    if (destination) destination.ariaCurrent = null;
    destination = undefined;
    mainTab.disabled = true;
    gallery.hidden = tiles.hidden = true;
  }

  return {
    show,
    receive,
    reset,
    select,
    displayed(id) {
      const f = branches.get(id);
      return comparing() && open.has(f) ? f.step : null;
    },
    get draft() {
      return candidate?.step;
    },
  };
}
