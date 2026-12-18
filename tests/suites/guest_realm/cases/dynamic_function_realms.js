const a = child().global, b = child().global;
let reads = 0;
const target = new Proxy(b.Function(), {
  get(o, key) {
    if (key === "prototype") reads++;
    return null;
  },
});
const f = Reflect.construct(a.Function, ["return globalThis"], target);
reads === 1 && f() === a
  && Object.getPrototypeOf(f) === b.Function.prototype
  && Object.getPrototypeOf(f.prototype) === a.Object.prototype;
