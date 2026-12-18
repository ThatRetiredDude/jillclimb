function reject(run) {
  try {
    run();
  } catch (err) {
    if (err instanceof RangeError) return;
    throw err;
  }
  throw new Error("Exceeded host limit");
}
const memory = n => new WebAssembly.Memory({ initial: n, maximum: 2 });
const table = n =>
  new WebAssembly.Table({ initial: n, maximum: 2, element: "externref" });
reject(() => memory(2));
reject(() => table(2));
const mem = memory(0), tab = table(0);
mem.grow(1);
tab.grow(1, 42);
reject(() => mem.grow(1));
reject(() => tab.grow(1));
reject(() => tab.set(1, 0));
mem.buffer.byteLength === 65536 && tab.length === 1 && tab.get(0) === 42;
