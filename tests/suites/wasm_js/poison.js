// Guest accessors must never see service arguments, cache entries or brands.
const api = WebAssembly;
const ByteView = Uint8Array;
const descriptor = { __proto__: null, get: poison, set: poison };
function poison() {
  throw Error("Guest prototype reached from Wasm bindings");
}
Object.defineProperty(Array.prototype, "0", descriptor);
Object.defineProperty(Object.prototype, "id", descriptor);
Object.defineProperty(Object.prototype, "get", descriptor);
WeakMap.prototype.get = WeakMap.prototype.set = poison;
Array.prototype[Symbol.iterator] = poison;
Array.prototype.join = poison;
Reflect.apply = Object.create = Object.defineProperty = poison;
globalThis.Uint8Array = globalThis.ArrayBuffer = poison;
globalThis.__willclimb = poison;

// Reflection, export creation and invocation still use the original intrinsics.
const compiled = new api.Module(bytes);
const imports = api.Module.imports(compiled);
if (imports.length !== 1 || imports[0].name !== "callback")
  throw Error("Bad metadata");
const x = new api.Instance(compiled, {
  app: {
    callback() {
      return new ByteView(x.mem.buffer)[0];
    },
  },
}).exports;
if (x.run() !== 17) throw Error("Lost callback or memory");
const table = new api.Table({ element: "anyfunc", initial: 1 }, x.read);
if (table.get(0) !== x.read) throw Error("Lost function identity");
true;
