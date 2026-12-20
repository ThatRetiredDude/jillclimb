// One cold module or JSON load per jitless process. A private context
// drains ready guest microtasks, including work detached from evaluation.
const { createHash } = require("node:crypto");
const { readFileSync } = require("node:fs");
const vm = require("node:vm");
const now = process.hrtime.bigint;

function json(bytes) {
  const { parse, stringify } = vm.runInNewContext("JSON");
  const start = now();
  const value = parse(bytes.toString("utf8"));
  const elapsed = now() - start;
  if (!bytes.equals(Buffer.from(stringify(value)))) {
    throw Error("json round trip failed");
  }
  return ["-", elapsed];
}

async function cell(bytes) {
  // Initialize Node's module machinery in the driver, including its
  // first-use warning. The measured source and context remain fresh.
  const bootstrap = new vm.SourceTextModule("export {};");
  bootstrap.linkRequests([]);
  bootstrap.instantiate();
  await bootstrap.evaluate();

  // Keep the buffers encoded until the guest requests them.
  const fields = [];
  let offset = 0;
  for (;;) {
    const end = bytes.indexOf(0, offset);
    if (end === -1) break;
    fields.push(bytes.subarray(offset, end));
    offset = end + 1;
  }
  fields.push(bytes.subarray(offset));
  const [code, output, trace, ...fixtures] = fields;
  const source = code.toString("utf8");
  const context = vm.createContext(
    { readFixture: i => fixtures[i].toString("utf8") },
    { microtaskMode: "afterEvaluate" },
  );
  const mock = readFileSync(__dirname + "/workload/mock.js", "utf8");
  const observe = vm.runInContext(mock, context);

  const start = now();
  const mod = new vm.SourceTextModule(source, { context });
  const compiled = now();
  mod.linkRequests([]);
  mod.instantiate();
  await mod.evaluate();
  const finished = now();

  const [events, result] = observe().split("\n");
  if (events !== trace.toString("utf8")) {
    throw Error("wrong call arguments, settlements or overlap");
  }
  const digest = createHash("sha256").update(result).digest("hex");
  if (digest !== output.toString("ascii"))
    throw Error("wrong emissions or writes");
  return [compiled - start, finished - compiled];
}

async function main() {
  if (!process.execArgv.includes("--jitless"))
    throw Error("expected jitless V8");
  if (!process.execArgv.includes("--no-lazy"))
    throw Error("pass --no-lazy to compile static functions before execution");
  const [kind, path] = process.argv.slice(2);
  const bytes = readFileSync(path);
  if (kind !== "json" && kind !== "module") throw Error("invalid sample kind");
  const timing = kind === "json" ? json(bytes) : await cell(bytes);
  console.log(timing.join(" "));
  process.exitCode = 0;
}

// A pending module can exhaust the job queue without resolving evaluate().
// In that case Node exits without a sample. Strict unhandled rejections
// also fail the process, even when the module itself succeeded.
process.exitCode = 1;
main().catch(error => console.error(error.message));
