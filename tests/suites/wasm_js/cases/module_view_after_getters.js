const W = WebAssembly, b = new ArrayBuffer(10, { maxByteLength: 10 });
const v = new Uint8Array(b, 2, 8), data = new DataView(b, 2, 8);
function restore() {
  b.resize(10);
  v.set([0, 97, 115, 109, 1, 0, 0, 0]);
}
b.resize(0);
const a = new W.Module(v, {
  get builtins() {
    restore();
    return [];
  },
});
b.resize(0);
const target = new Proxy(function() {}, {
  get() {
    restore();
    return W.Module.prototype;
  },
});
const c = Reflect.construct(W.Module, [data], target);
b.transfer();
let count = 0;
const options = {
  get builtins() {
    count++;
    return [];
  },
};
const detached = [v, data].every(view => {
  try {
    new W.Module(view, options);
  } catch (e) {
    return e instanceof W.CompileError;
  }
});
detached && count === 2 && a instanceof W.Module && c instanceof W.Module;
