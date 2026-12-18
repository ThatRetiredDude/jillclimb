const [shared, defined, invalid] = inputs.map(bytes => new Uint8Array(bytes));
const module = new WebAssembly.Module(shared);
function rejects(cls, fn) {
  try {
    fn();
  } catch (e) {
    if (e instanceof cls) return;
    throw e;
  }
  throw Error("expected " + cls.name);
}
if (WebAssembly.validate(invalid))
  throw Error("accepted underaligned immediate");
const unshared = new WebAssembly.Memory({ initial: 1, maximum: 2 });
rejects(
  WebAssembly.LinkError,
  () => new WebAssembly.Instance(module, { m: { mem: unshared } }),
);
for (const mem of [
  new WebAssembly.Memory({ initial: 1, maximum: 2, shared: true }),
  new WebAssembly.Instance(new WebAssembly.Module(defined)).exports.mem,
]) {
  const x = new WebAssembly.Instance(module, { m: { mem } }).exports;
  if (!(mem.buffer instanceof SharedArrayBuffer))
    throw Error("lost shared flag");
  const old = new Uint8Array(mem.buffer);
  old[0] = 254;
  if (x.add(0) !== 254 || old[0] !== 255) throw Error("lost atomic write");
  if (x.cas(1n, 0n) !== 255n || old[0] !== 255)
    throw Error("failed comparison wrote");
  if (x.cas(511n, 257n) !== 255n || old[0] !== 1)
    throw Error("failed to truncate operands");
  rejects(WebAssembly.RuntimeError, () => x.add(1));
  rejects(WebAssembly.RuntimeError, () => x.add(65536));
  rejects(WebAssembly.RuntimeError, () => x.wait());
  if (x.notify() !== 0) throw Error("phantom waiter");
  const waiter = Atomics.waitAsync(new Int32Array(mem.buffer), 0, 1);
  if (!waiter.async || x.grow() !== 1) throw Error("missing waiter");
  if (x.notify() !== 1 || x.notify() !== 0)
    throw Error("wrong notification count");
  if (x.add(65536) !== 0) throw Error("expected fresh page");
  old[4] = 9;
  const current = new Uint8Array(mem.buffer);
  if (current[4] !== 9 || current[65536] !== 1)
    throw Error("lost writes after growth");
  if (old.length !== 65536 || current.length !== 131072)
    throw Error("wrong alias lengths");
  old[0] = 42;
  if (x.add(0) !== 42 || old[0] !== 43 || current[0] !== 43)
    throw Error("lost alias");
}
true;
