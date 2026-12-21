import init, { Session } from "./engine.js?v=BUILD";
import { pack, unpack, windowVersion } from "./checkpoint.js?v=BUILD";
import { transform } from "./jsx.js?v=BUILD";

// Guest execution can be terminated at any point. Only the history
// worker commits snapshots. This worker has no store or cursor.
let repl;
let firstImage;

function inspect(hasVariables) {
  // A failed inspection must not invalidate a good checkpoint.
  const updates = { view: null };
  try {
    updates.view = repl.view();
  } catch {}
  if (!hasVariables) {
    try {
      updates.variables = JSON.parse(repl.variables());
    } catch {}
  }
  return updates;
}

function evaluate(source, version) {
  // Bound the copy into Wasm before the host checks the UTF-8 byte length.
  if (source.length > 64 * 1024) throw new Error("script exceeds 64 KiB");
  // Keep JSX for the transcript. Only jillclimb runs the transformed script.
  const script = transform(source);
  const turn = {
    source,
    jsx: script !== source,
    output: JSON.parse(repl.run(script)),
    ...pack(repl.save(), firstImage),
    memory: repl.memory(),
    fuel: repl.fuel(),
  };
  if (version) turn.windowVersion = version;
  Object.assign(turn, inspect(false));
  turn.variables ??= null;
  return turn;
}

async function execute(task) {
  if (task.engine) await init({ module_or_path: task.engine });
  if (task.type === "seed") {
    repl?.free();
    repl = new Session();
    firstImage = undefined;
    const turns = [];
    for (const [i, source] of task.sources.entries()) {
      const turn = evaluate(source, windowVersion);
      firstImage ??= await unpack(turn);
      turns.push({ ...turn, parent: i ? i - 1 : null, branch: 0 });
    }
    return turns;
  }

  if (task.first) firstImage = await unpack(task.first);
  if (task.restore || task.upgrade) {
    repl?.free();
    repl = task.upgrade
      ? new Session()
      : Session.restore(
        task.restore === "root"
          ? firstImage
          : await unpack(task.restore, firstImage),
      );
  }
  return task.type === "seek"
    ? inspect(task.hasVariables)
    : evaluate(task.source, task.upgrade ? windowVersion : task.version);
}

self.onmessage = async ({ data }) => {
  try {
    self.postMessage({ result: await execute(data) });
  } catch (error) {
    // The realm may have changed. The history worker discards this
    // evaluator and keeps the last committed turn.
    self.postMessage({ error: String(error) });
  }
};
