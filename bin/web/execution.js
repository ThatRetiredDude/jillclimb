import { inspectionCurrent, windowVersion } from "./checkpoint.js?v=BUILD";

const wasm = new URL("./engine_bg.wasm?v=BUILD", import.meta.url);
const evaluator = new URL("./evaluator.js?v=BUILD", import.meta.url);
const image = ({ snapshot, shared }) => ({ snapshot, shared });

export async function createExecutions() {
  const response = await fetch(wasm);
  if (!response.ok) throw new Error("cannot load the engine");
  const engine = WebAssembly.compileStreaming
      && response.headers.get("Content-Type") === "application/wasm"
    ? await WebAssembly.compileStreaming(response)
    : await WebAssembly.compile(await response.arrayBuffer());

  // Only active computations need their own worker. Keep one idle so
  // consecutive inputs can use the warm VM at their exact checkpoint.
  let idle;
  return (task, first, base) => {
    const runner = idle ?? {
      worker: new Worker(evaluator, { type: "module" }),
      engine,
    };
    idle = undefined;
    const { worker } = runner;
    let resolve;
    const done = new Promise(r => resolve = r);
    function finish(outcome) {
      // Cancel can race a posted result. Never terminate a worker
      // that has already been assigned to someone else.
      if (!resolve) return;
      resolve(outcome);
      resolve = null;
      worker.onmessage = worker.onerror = worker.onmessageerror = null;
      if (outcome.error !== undefined || idle) {
        worker.terminate();
      } else {
        runner.engine = undefined;
        if (task.type === "seed") {
          runner.first = outcome.result[0];
          runner.at = outcome.result.at(-1);
        } else {
          runner.first = first;
          runner.at = task.type === "run" ? outcome.result : base;
        }
        idle = runner;
      }
    }
    worker.onmessage = e => finish(e.data);
    worker.onerror = worker.onmessageerror = e => {
      e.preventDefault();
      finish({ error: e.message || "cannot execute this checkpoint" });
    };

    const message = { ...task, engine: runner.engine };
    if (base) {
      if (runner.first !== first) message.first = image(first);
      if (runner.at !== base)
        message.restore = base === first ? "root" : image(base);
      if (task.type === "seek") {
        message.hasVariables = inspectionCurrent(base);
      } else {
        // Only the empty root may start a new renderer. Older
        // checkpoints still borrow bytes from the original image.
        message.version = base.windowVersion;
        message.upgrade = base === first && message.version !== windowVersion
          && base.source === "// Blank workspace";
      }
    }
    try {
      try {
        worker.postMessage(message);
      } catch (error) {
        if (!message.engine || error.name !== "DataCloneError") throw error;
        worker.postMessage({ ...message, engine: wasm.href });
      }
    } catch (error) {
      finish({ error });
    }
    return { done, cancel: () => finish({ error: "stopped" }) };
  };
}
