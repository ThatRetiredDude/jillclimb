// The callback sees current Wasm bytes. A nested call reads JS writes,
// grows memory, and detaches the previous buffer before returning.
const module = new WebAssembly.Module(bytes);
let calls = 0;
const { exports: x } = new WebAssembly.Instance(module, {
  app: {
    callback() {
      calls++;
      const old = x.mem.buffer;
      const a = new Uint8Array(old);
      if (a[0] !== 17) throw Error("stale memory in callback");
      a[0] = 42;
      x.grow();
      if (old.byteLength !== 0) throw Error("old memory still attached");
      return x.read();
    },
  },
});
const first = x.mem.buffer;
let blocked = false;
try {
  first.transfer();
} catch (e) {
  blocked = e instanceof TypeError;
}
if (!blocked || first.byteLength !== 65536) throw Error("missing detach key");
if (x.run() !== 42 || calls !== 1) throw Error("replayed callback");

// A trap preserves writes and unwinds only the failed invocation.
try {
  x.trap();
  throw Error("missing trap");
} catch (e) {
  if (!(e instanceof WebAssembly.RuntimeError)) throw e;
}
if (x.read() !== 83 || new Uint8Array(x.mem.buffer)[0] !== 83)
  throw Error("lost write");
true;
