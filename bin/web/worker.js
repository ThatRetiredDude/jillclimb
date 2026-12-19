import init, { Session } from "./engine.js?v=BUILD";
import { pack, unpack, windowVersion } from "./checkpoint.js?v=BUILD";
import { transform } from "./jsx.js?v=BUILD";

// Each turn belongs to one branch. Other branches share its snapshot by
// following parent indices, never by copying or replaying the prefix.
const path = location.pathname;
let db;
let turns = [];
let tips = [];
let index;
let branch;
let session;
let firstImage;
let revision;
let replacing = false;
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
// the changed turns. Only the first snapshot stays on the JS heap.
function turnKeys() {
  return IDBKeyRange.bound([path, 0], [path, Infinity]);
}

async function load() {
  const [saved, history] = await new Promise((resolve, reject) => {
    const tx = db.transaction("timelines");
    const store = tx.objectStore("timelines");
    const cursor = store.get(path);
    const nodes = store.getAll(turnKeys());
    tx.oncomplete = () => resolve([cursor.result, nodes.result]);
    tx.onabort = () => reject(tx.error);
  });
  revision = saved?.revision ?? 0;
  if (!saved) return null;
  if (saved.version === undefined && Array.isArray(saved.turns)) {
    // The linear demo stored everything in the cursor record, including
    // any checkpoints after a rewind. Migrate those as part of Main.
    saved.turns.forEach((turn, i) => {
      turn.parent = i ? i - 1 : null;
      turn.branch = 0;
      dirty.add(i);
    });
    return { turns: saved.turns, branch: 0, index: saved.index };
  }
  if (
    ![2, 3].includes(saved.version) || saved.count !== history.length
    || !history.length
  ) {
    throw new Error("invalid or incompatible timeline");
  }
  return { turns: history, branch: saved.branch, index: saved.index };
}

function save() {
  return new Promise((resolve, reject) => {
    const tx = db.transaction("timelines", "readwrite");
    const store = tx.objectStore("timelines");
    const cursor = store.get(path);
    let next;
    cursor.onsuccess = () => {
      // A stale tab must not reuse indices another tab has already saved.
      const current = cursor.result?.revision ?? 0;
      if (revision !== undefined && revision !== current) return;
      next = dirty.size ? current + 1 : current;
      if (replacing) store.delete(turnKeys());
      for (const i of dirty) store.put(turns[i], [path, i]);
      store.put({
        version: 3,
        revision: next,
        count: turns.length,
        index,
        branch,
      }, path);
    };
    tx.oncomplete = () => resolve(next);
    tx.onabort = () => reject(tx.error);
  });
}

// Previews make scrubbing instant. Always refresh the selected window from
// the VM, even if the variables preview is current. A failed inspection
// must not invalidate an otherwise good checkpoint.
function inspect(repl, turn) {
  try {
    turn.view = repl.view();
  } catch {
    turn.view = null;
  }
  if (turn.variables?.version === 2) return;
  try {
    turn.variables = JSON.parse(repl.variables());
  } catch {
    turn.variables ??= null;
  }
}

function evaluate(repl, source, first, version) {
  // Bound the copy into Wasm before the host checks the UTF-8 byte length.
  if (source.length > 64 * 1024) throw new Error("script exceeds 64 KiB");
  // Keep the original JSX for the transcript and command recall. Only
  // jillclimb executes the transformed script, never the worker.
  const script = transform(source);
  const output = JSON.parse(repl.run(script));
  const turn = {
    source,
    jsx: script !== source,
    output,
    ...pack(repl.save(), first),
    memory: repl.memory(),
    fuel: repl.fuel(),
  };
  if (version) turn.windowVersion = version;
  inspect(repl, turn);
  return turn;
}

function readTips() {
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

async function restore(id, selected) {
  // At a shared ancestor the cursor alone can't tell us which future to show.
  let cursor = tips[selected];
  while (cursor != null && cursor !== id) cursor = turns[cursor].parent;
  const turn = turns[id];
  if (cursor == null) throw new Error("cannot restore this checkpoint");
  const repl = Session.restore(
    id === 0 ? firstImage : await unpack(turn, firstImage),
  );
  // Updating a preview is not a timeline edit. Don't invalidate another
  // tab's save just because this tab inspected an older checkpoint.
  inspect(repl, turn);
  return repl;
}

async function change(
  {
    type,
    sources,
    source,
    fresh,
    action,
    index: selection,
    branch: selected,
    cursor,
  },
) {
  if (type === "init" || type === "reset" || type === "stop") {
    await init({
      module_or_path: new URL("./engine_bg.wasm?v=BUILD", import.meta.url),
    });
    db ??= await openStore().catch(() => null);
    const saved = type !== "reset" && db && await load();
    if (saved) {
      ({ turns, index, branch } = saved);
      tips = readTips();
      firstImage = await unpack(turns[0]);
      // Another tab can move the shared cursor without editing history.
      // Stop keeps this tab's cursor only if it still refers to that history.
      const keepCursor = type === "stop" && cursor
        && cursor.revision === revision;
      if (keepCursor) ({ index, branch } = cursor);
      session = await restore(index, branch);
      if (!dirty.size && !keepCursor) return;
    } else {
      const fresh = new Session();
      const history = [];
      let first;
      for (const [i, script] of sources.entries()) {
        const turn = evaluate(fresh, script, first, windowVersion);
        first ??= await unpack(turn);
        history.push({ ...turn, parent: i ? i - 1 : null, branch: 0 });
      }
      session?.free();
      session = fresh;
      firstImage = first;
      turns = history;
      branch = 0;
      index = history.length - 1;
      tips = [index];
      replacing = true;
      dirty.clear();
      for (const i of turns.keys()) dirty.add(i);
    }
  } else if (type === "seek") {
    const restored = await restore(selection, selected);
    session?.free();
    session = restored;
    index = selection;
    branch = selected;
  } else if (type === "run") {
    // Start a preset at the common blank checkpoint. Don't move the
    // cursor or create a branch until the component has rendered.
    const parent = fresh ? 0 : index;
    // The guest renderer lives in the snapshot. Only the empty root can
    // start a new one without dropping user state. Keep firstImage intact:
    // older branches still borrow bytes from it.
    const version = turns[parent].windowVersion;
    const upgrade = parent === 0 && version !== windowVersion
      && turns[0].source === "// Blank workspace";
    if (parent !== index || upgrade) {
      session?.free();
      session = null;
    }
    session ??= upgrade ? new Session() : await restore(parent, branch);
    let next;
    try {
      next = evaluate(
        session,
        source,
        firstImage,
        upgrade ? windowVersion : version,
      );
    } catch (error) {
      // A stopped computation may have changed the realm. Never commit a
      // partial turn or create a branch when evaluation fails.
      session.free();
      session = null;
      throw error;
    }
    if (parent !== tips[branch]) branch = tips.length;
    turns.push({ ...next, action, parent, branch });
    index = turns.length - 1;
    tips[branch] = index;
    dirty.add(index);
  }

  if (!db) return "storage unavailable; new checkpoints last until reload";
  try {
    const next = await save();
    if (next === undefined)
      return "another tab changed the timeline; this tab's changes are unsaved";
    revision = next;
    replacing = false;
    dirty.clear();
  } catch {
    return "could not save this change; keep this tab open";
  }
}

// Keep snapshots in the worker. After loading the tree only one preview
// can change per request, even when the reader switches branches.
function preview({ snapshot, shared, ...entry }) {
  return entry;
}

self.onmessage = async event => {
  try {
    const warning = await change(event.data);
    const initial = ["init", "reset", "stop"].includes(event.data.type);
    const data = initial
      ? { turns: turns.map(preview) }
      : { turn: preview(turns[index]) };
    self.postMessage({
      type: "state",
      index,
      branch,
      revision,
      ...data,
      warning,
    });
  } catch (error) {
    self.postMessage({ type: "error", message: String(error) });
  }
};
