import { maxNodes, maxView } from "./elements.js?v=BUILD";

// Resolve the event in the window *before* this step. Listener indices
// can change on render while the mounted control keeps its identity.
function control(view, prop, listener) {
  if (!view || view.length > maxView) return null;
  const todo = [JSON.parse(view)];
  const counts = new Map();
  for (let n = 0; todo.length && n < maxNodes; n++) {
    const el = todo.pop();
    if (!el?.type) continue;
    const position = (counts.get(el.type) ?? 0) + 1;
    counts.set(el.type, position);
    if (el[prop] === listener)
      return {
        instance: Number.isSafeInteger(el.instance) ? el.instance : null,
        id: typeof el.props?.id === "string" ? el.props.id : null,
        position: el.type + " " + position,
      };
    if (Array.isArray(el.children)) {
      for (let i = el.children.length - 1; i >= 0; i--)
        todo.push(el.children[i]);
    }
  }
  return null;
}

function readEvent(step, nodes) {
  // A user can submit the same ui.click(...) text as an ordinary script.
  if (typeof step.action !== "string") return null;
  const call = /^ui\.(click|change)\((.*)\)$/s.exec(step.source);
  if (!call) return null;
  try {
    const [listener, ...args] = JSON.parse("[" + call[2] + "]");
    const click = call[1] === "click";
    const view = nodes[step.parent]?.view;
    const target = control(view, click ? "onClick" : "onChange", listener);
    return {
      kind: call[1],
      listener,
      control: target,
      key: target?.instance
        ? JSON.stringify([target.instance, call[1], args])
        : null,
      data: click ? args[0] : { value: args[0], checked: args[1] },
    };
  } catch {
    return null;
  }
}

export function createDifferences(nodes, tips) {
  // A branch owns a contiguous sequence of steps from birth to tip.
  // Comparing direct siblings needs none of their earlier ancestors.
  const steps = tips.map(() => []);
  for (const step of nodes) steps[step.branch].push(step);
  const peers = new Map();
  let mainSplit;
  for (let id = 1; id < steps.length; id++) {
    const at = nodes[steps[id][0].parent];
    if (!peers.has(at)) peers.set(at, [at.branch]);
    peers.get(at).push(id);
    if (!at.branch && (!mainSplit || at.depth > mainSplit.depth))
      mainSplit = at;
  }

  const events = new Map();
  function event(step) {
    if (!step) return null;
    if (!events.has(step)) events.set(step, readEvent(step, nodes));
    return events.get(step);
  }

  function sameRecording(a, b) {
    return a.source === b.source && a.action === b.action
      && (a.action == null || nodes[a.parent]?.view === nodes[b.parent]?.view);
  }

  function matches(a, b) {
    if (sameRecording(a, b)) return true;
    if (a.action == null || a.action !== b.action) return false;
    const left = event(a)?.key, right = event(b)?.key;
    // Old saves without window identities still have the recorded input.
    return left && right ? left === right : a.source === b.source;
  }

  const cache = new Map();
  function hover(id) {
    if (cache.has(id)) return cache.get(id);
    const a = steps[id];
    const shared = id === 0 ? mainSplit : nodes[a[0].parent];
    let best = null;
    for (const other of peers.get(shared) ?? []) {
      if (other === id) continue;
      const b = steps[other];
      const i = shared.depth + 1 - a[0].depth;
      const j = shared.depth + 1 - b[0].depth;
      let matched = 0;
      while (
        a[i + matched] && b[j + matched]
        && matches(a[i + matched], b[j + matched])
      ) matched++;
      // Peers are in creation order, so ties favor the oldest path.
      if (best && matched <= best.matched) continue;
      best = {
        other,
        shared,
        matched,
        left: a[i + matched] ?? null,
        right: b[j + matched] ?? null,
      };
      if (!best.left) break;
    }
    if (best) best.events = [event(best.left), event(best.right)];
    cache.set(id, best);
    return best;
  }

  // Group one row of inputs. Use a consistent rule across the row when
  // an old save lacks control identities. Pairwise fallback could make
  // a click belong to two different groups depending on selection order.
  function groupInputs(row) {
    const literal = new Set();
    for (const step of row)
      if (step.action != null && !event(step)?.key) literal.add(step.action);
    const byAction = new Map();
    const groupAt = new Map();
    for (const step of row) {
      const { action } = step;
      const key = action == null || literal.has(action)
        ? step.source
        : event(step).key;
      if (!byAction.has(action)) byAction.set(action, new Map());
      const groups = byAction.get(action);
      if (!groups.has(key)) groups.set(key, step);
      groupAt.set(step, groups.get(key));
    }
    return groupAt;
  }

  hover.compare = (selection, title) => {
    const ids = [...new Set(selection)].filter(id =>
      Number.isInteger(id) && tips[id]
    );
    if (ids.length < 2) return null;

    // Walk only the selected histories. Thousands of tips can inherit
    // the same long sequence. Each checkpoint appears in its row once.
    const rows = [], seen = new Set();
    let shortest = Infinity;
    for (const id of ids) {
      shortest = Math.min(shortest, tips[id].depth);
      for (let s = tips[id]; s && !seen.has(s); s = nodes[s.parent]) {
        seen.add(s);
        (rows[s.depth] ??= []).push(s);
      }
    }
    let d = shortest;
    while (rows[d].length > 1) d--;
    const shared = rows[d][0];

    let inputs;
    while (++d < rows.length) {
      const row = rows[d], first = row[0];
      if (d <= shortest && row.every(s => sameRecording(first, s))) continue;
      inputs = groupInputs(row);
      if (d > shortest || row.some(s => inputs.get(s) !== first)) break;
    }

    // Later-born branches inherit their parent's step at this depth.
    // Parents precede their children in branch creation order.
    const at = [];
    for (const branch of steps) {
      const birth = branch[0];
      at.push(
        d < birth.depth
          ? at[nodes[birth.parent].branch]
          : branch[d - birth.depth] ?? null,
      );
    }
    const members = ids.map(branch => ({ branch, step: at[branch] }));
    const groups = groupBy(members, m => inputs?.get(m.step) ?? null);
    const labels = inputLabels([...groups.keys()], title, event);
    return {
      shared,
      matched: d - shared.depth - 1,
      groups: Array.from(groups, ([step, members]) => ({
        label: labels.get(step),
        members,
      })),
    };
  };
  hover.at = (branch, depth) => {
    let path = steps[branch];
    while (depth < path[0].depth) path = steps[nodes[path[0].parent].branch];
    return path[depth - path[0].depth] ?? path.at(-1);
  };
  return hover;
}

// Put the differing text near the start so even ellipsized strings
// distinguish two long inputs with the same title or prefix.
function excerptAt(s, i) {
  if (i === s.length) return "(end of input)";
  const before = s.slice(Math.max(i - 8, 0), i);
  const context = before.slice(before.lastIndexOf("\n") + 1);
  const after = s[i] + s.slice(i + 1, i + 40).split("\n", 1)[0];
  return (context.length < i ? "…" : "") + JSON.stringify(context + after)
    + (i + after.length < s.length ? "…" : "");
}

function groupBy(items, key) {
  const groups = new Map();
  for (const item of items) {
    const k = key(item);
    if (!groups.has(k)) groups.set(k, []);
    groups.get(k).push(item);
  }
  return groups;
}

// Some of the variants may differ only later in the same script.
// Include another excerpt for just those variants, skipping past
// the prefix we've already scanned.
function excerpts(distinct) {
  const labels = new Map();
  const pending = [{ strings: distinct, from: 0, context: "" }];
  while (pending.length) {
    const { strings, from, context } = pending.pop();
    const first = strings[0];
    let i = from;
    while (i < first.length && strings.every(s => s[i] === first[i])) i++;
    for (const [part, variants] of groupBy(strings, s => excerptAt(s, i))) {
      const label = part + context;
      if (variants.length === 1) labels.set(variants[0], label);
      else
        pending.push({
          strings: variants,
          from: i + 1,
          context: " · " + label,
        });
    }
  }
  return labels;
}

const cues = [
  e => e?.kind ?? "run",
  e => JSON.stringify(e?.data?.value),
  e =>
    typeof e?.data?.checked === "boolean"
    && (e.data.checked ? "checked" : "unchecked"),
  e => {
    const id = e?.data?.id ?? e?.control?.id;
    return typeof id === "string" && id && "#" + id;
  },
  e => e?.control?.position,
  e => e?.control?.instance && "control " + e.control.instance,
  e => e && "handler " + e.listener,
];
const source = s => s.source;

function inputLabels(steps, title, event) {
  const labels = new Map([[null, null]]);
  for (const s of steps) if (s) labels.set(s, title(s));

  // Only add details where the visible titles would collide. For
  // example, two edits can share a value but target different fields.
  const prefix = s => labels.get(s).slice(0, 16);
  let ties = [...groupBy(steps.filter(Boolean), prefix).values()]
    .filter(group => group.length > 1);
  if (!ties.length) return labels;
  for (const field of [
    title,
    ...cues.map(cue => s => cue(event(s)) || null),
    s => s.action ?? null,
    source,
  ]) {
    const remaining = [];
    for (const tie of ties) {
      const variants = groupBy(tie, field);
      if (variants.size === 1 || variants.has(null)) {
        remaining.push(tie);
        continue;
      }
      const keys = [...variants.keys()];
      const snippets =
        field === title || field === source || keys.some(k => k.length > 24)
          ? excerpts(keys)
          : null;
      for (const [value, group] of variants) {
        const prefix = snippets?.get(value) ?? value;
        for (const s of group) {
          const rest = field === title ? "" : " · " + labels.get(s);
          labels.set(s, prefix + rest);
        }
        if (group.length > 1) remaining.push(group);
      }
    }
    if (!remaining.length) break;
    ties = remaining;
  }
  return labels;
}

export function differenceLabels({ left, right, events }, title) {
  const labels = inputLabels(
    [left, right],
    title,
    s => events[s === left ? 0 : 1],
  );
  return [labels.get(left), labels.get(right)];
}
