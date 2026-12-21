import { createExecutions } from "./execution.js?v=BUILD";
import { linkSources } from "./source-links.js?v=BUILD";

// One writer per page. Execution workers propose results with no
// history indices. Only this worker assigns branches and commits.
const path = location.pathname;
let execute;
let turns = [];
let tips = [];
const sessions = new Map();
let active; // Reload resumes this session, including any fork it makes.
let epoch = 0;
let db;
let revision;
let warning;
let replacing = false;
let cursorChanged = false;
const dirty = new Set();

function openStore() {
  return new Promise((resolve, reject) => {
    const request = indexedDB.open("jillclimb", 1);
    request.onupgradeneeded = () =>
      request.result.createObjectStore("timelines");
    request.onerror = () => reject(request.error);
    request.onsuccess = () => resolve(request.result);
  });
}

// Keep the old path key for the cursor and commit it atomically with just
// the changed turns.
function turnKeys() {
  return IDBKeyRange.bound([path, 0], [path, Infinity]);
}

async function load(reset) {
  const [saved, history] = await new Promise((resolve, reject) => {
    const tx = db.transaction("timelines");
    const store = tx.objectStore("timelines");
    const cursor = store.get(path);
    const nodes = reset ? null : store.getAll(turnKeys());
    tx.oncomplete = () => resolve([cursor.result, nodes?.result]);
    tx.onabort = () => reject(tx.error);
  });
  const revision = saved?.revision ?? 0;
  if (!saved || reset) return { revision };
  if (saved.version === undefined && Array.isArray(saved.turns)) {
    // The linear demo stored everything in the cursor record, including
    // any checkpoints after a rewind. Migrate those as part of Main.
    saved.turns.forEach((turn, i) => {
      turn.parent = i ? i - 1 : null;
      turn.branch = 0;
    });
    return {
      revision,
      turns: saved.turns,
      branch: 0,
      index: saved.index,
      migrate: true,
    };
  }
  if (
    ![2, 3].includes(saved.version) || saved.count !== history.length
    || !history.length
  ) {
    throw new Error("invalid or incompatible timeline");
  }
  return { revision, turns: history, branch: saved.branch, index: saved.index };
}

function write(store, saved) {
  // A stale tab must not reuse indices another tab has already saved.
  const current = saved?.revision ?? 0;
  if ((revision ?? 0) !== current) return;
  const next = dirty.size ? current + 1 : current;
  if (replacing) store.delete(turnKeys());
  for (const i of dirty) store.put(turns[i], [path, i]);
  // Another tab may have scrubbed without changing the revision.
  // A background append must preserve that cursor as well.
  const { index, branch } = cursorChanged || !saved ? active : saved;
  store.put({
    version: 3,
    revision: next,
    count: turns.length,
    index,
    branch,
  }, path);
  return next;
}

function save() {
  return new Promise((resolve, reject) => {
    const tx = db.transaction("timelines", "readwrite");
    const store = tx.objectStore("timelines");
    const cursor = store.get(path);
    let next;
    cursor.onsuccess = () => {
      try {
        next = write(store, cursor.result);
      } catch {
        // put can throw before queuing the request. Handle that as a
        // failed save so the in-memory sessions remain usable.
        tx.abort();
      }
    };
    tx.oncomplete = () => resolve(next);
    tx.onabort = () => reject(tx.error);
  });
}

async function commit() {
  if (!db) return "storage unavailable; new checkpoints last until reload";
  try {
    const next = await save();
    if (next === undefined)
      return "another tab changed the timeline; this tab's changes are unsaved";
    revision = next;
    cursorChanged = replacing = false;
    dirty.clear();
  } catch {
    return "could not save this change; keep this tab open";
  }
}

function readTips(turns) {
  const leaves = [];
  for (const [i, { parent, branch }] of turns.entries()) {
    if (
      (i === 0
        ? parent !== null
        : !Number.isInteger(parent) || parent < 0 || parent >= i)
      || !Number.isInteger(branch) || branch < 0 || branch > leaves.length
      || (branch < leaves.length && leaves[branch] !== parent)
    ) {
      throw new Error("invalid timeline branch");
    }
    leaves[branch] = i;
  }
  return leaves;
}

function checkCursor(id, branch, history = turns, leaves = tips) {
  // At a shared ancestor the cursor alone can't tell us which future to show.
  if (Number.isInteger(branch) && Number.isInteger(id)) {
    for (let i = leaves[branch]; i != null; i = history[i].parent)
      if (i === id) return;
  }
  throw new Error("cannot restore this checkpoint");
}

async function open({ type, sources, alternatives = [], cursor }) {
  execute ??= await createExecutions();
  db ??= await openStore().catch(() => null);
  // A warm reset must use our last observed revision. A cold reset
  // (after a failed load) needs only the revision, not a readable tree.
  const saved = !db || (type === "reset" && turns.length)
    ? { revision }
    : await load(type === "reset");
  let { turns: history, index, branch } = saved;
  const seed = !history;
  if (seed) {
    const { result, error } = await execute({ type: "seed", sources }).done;
    if (error !== undefined) throw error;
    history = result;
    // Each example input starts from the same live UI. Publish the
    // siblings together so the first render shows a complete fork.
    const parent = history.length - 1;
    for (const [branch, { source, action }] of alternatives.entries()) {
      const { result, error } = await execute(
        { type: "run", source },
        history[0],
        history[parent],
      ).done;
      if (error !== undefined) throw error;
      Object.assign(result, { parent, branch, action });
      history.push(result);
    }
  }
  const keepCursor = !seed && type === "stop" && cursor
    && cursor.revision === saved.revision;
  if (keepCursor) ({ index, branch } = cursor);
  const leaves = readTips(history);
  if (seed) {
    branch = 0;
    index = leaves[0];
  }
  checkCursor(index, branch, history, leaves);
  if (!seed) {
    const turn = history[index];
    const { result, error } = await execute({ type: "seek" }, history[0], turn)
      .done;
    if (error !== undefined) throw error;
    Object.assign(turn, result);
    turn.variables ??= null;
  }
  if (seed) history.forEach((_, i) => linkSources(history, i));
  else linkSources(history, index);

  // A failed reset leaves every cursor and running computation intact.
  for (const s of sessions.values()) cancel(s);
  sessions.clear();
  active = { index, branch };
  sessions.set(undefined, active);
  epoch++;
  turns = history;
  tips = leaves;
  revision = saved.revision;
  replacing = seed;
  dirty.clear();
  if (seed || saved.migrate) { for (const i of turns.keys()) dirty.add(i); }
  cursorChanged = !!(dirty.size || keepCursor);
  warning = cursorChanged ? await commit() : undefined;
  return seed;
}

function preview({ snapshot, shared, ...entry }) {
  return entry;
}

function post({ session, request }, data) {
  self.postMessage({ session, request, epoch, revision, warning, ...data });
}

function state(message, { index, branch }, data) {
  post(message, {
    type: "state",
    index,
    branch,
    turn: preview(turns[index]),
    ...data,
  });
}

function cancel(s) {
  if (!s?.job) return false;
  s.job.cancel();
  s.job = null;
  return true;
}

async function activate(s, index, branch) {
  cursorChanged ||= active.index !== index || active.branch !== branch;
  active = s;
  Object.assign(s, { index, branch });
  if (cursorChanged) warning = await commit();
}

// Order edits, saves and replies together. A job enters this queue
// to read its parent and again to commit, never during execution.
let tail = Promise.resolve();
function ordered(message, fn) {
  return tail = tail.then(fn).catch(error => {
    post(message, {
      type: message.type === "focus" ? "focused" : "error",
      message: String(error),
    });
  });
}

async function start(message, receivedEpoch) {
  const { type } = message;
  const key = message.session ?? undefined;
  if ((message.epoch ?? receivedEpoch) !== epoch)
    throw new Error("the timeline was replaced");
  if (key !== undefined && typeof key !== "string")
    throw new Error("invalid session");
  if (key === undefined && ["init", "stop", "reset"].includes(type)) {
    const seeded = await open(message);
    const { index, branch } = active;
    post(message, {
      type: "state",
      seeded,
      index,
      branch,
      turns: turns.map(preview),
    });
    return;
  }

  let s = key === undefined ? active : sessions.get(key);
  if (type === "close" && key !== undefined) {
    if (s === active) return; // Still in use outside the comparison.
    cancel(s);
    sessions.delete(key);
    return;
  }
  if (type === "focus") {
    // A running pane may finish before the page sees its reply.
    // With no explicit seek, follow that session across the commit.
    const { index, branch } = "index" in message || "branch" in message
      ? message
      : s ?? {};
    if (!s || s.index !== index || s.branch !== branch) {
      if (s?.job) throw new Error("this session is busy");
      checkCursor(index, branch);
      if (!s) sessions.set(key, s = {});
    }
    await activate(s, index, branch);
    post(message, { type: "focused", index, branch });
    return;
  }
  if (type === "cancel" && s) {
    state(message, s, { cancelled: cancel(s) });
    return;
  }
  if (type !== "seek" && type !== "run") throw new Error("unknown request");
  if (s?.job) throw new Error("this session is busy");
  const { index, branch } = type === "seek" || message.index !== undefined
    ? message
    : s ?? {};
  checkCursor(index, branch);
  if (!s) sessions.set(key, s = { index, branch });
  // A locally scrubbed pane can run without first restoring a VM.
  // Stop and errors keep it at the requested checkpoint.
  if (type === "run" && key !== undefined) {
    if (s === active) await activate(s, index, branch);
    else Object.assign(s, { index, branch });
  }
  const job = s.job = execute(
    { type, source: message.source },
    turns[0],
    turns[index],
  );
  return { s, job, parent: index, branch };
}

self.onmessage = async ({ data }) => {
  const received = epoch;
  const work = await ordered(data, () => start(data, received));
  if (!work) return;
  const { s, job, parent, branch } = work;
  const { result, error } = await job.done;
  await ordered(data, async () => {
    if (s.job !== job) return;
    s.job = null;
    if (error !== undefined) throw error;
    const append = data.type === "run";
    if (append) {
      // A sibling may have advanced this tip while we evaluated.
      // Both results survive, including two runs at the same tip.
      const extend = data.fork !== true && tips[branch] === parent;
      s.branch = extend ? branch : tips.length;
      s.index = tips[s.branch] = turns.length;
      Object.assign(result, { action: data.action, parent, branch: s.branch });
      turns.push(result);
      dirty.add(s.index);
    } else {
      s.branch = branch;
      s.index = parent;
      Object.assign(turns[parent], result);
      turns[parent].variables ??= null;
    }
    linkSources(turns, s.index);
    if (s === active) cursorChanged = true;
    if (append || cursorChanged) warning = await commit();
    state(data, s, append ? { appended: true } : {});
  });
};
