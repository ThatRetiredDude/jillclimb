let k = Symbol(),
  trace = "",
  t = { a: 1, b: 2 },
  desc = Reflect.getOwnPropertyDescriptor;
t[k] = 3;
let p = new Proxy(t, {
  ownKeys() {
    trace += "K";
    return [k, "b", "a", "x"];
  },
  getOwnPropertyDescriptor(t, key) {
    trace += key === k ? "S" : key;
    return desc(t, key);
  },
  get(t, key, r) {
    if (r !== p) throw 0;
    trace += "G";
    Reflect.deleteProperty(t, "a");
    return t[key];
  },
});
Reflect.ownKeys = Reflect.get = Reflect.getOwnPropertyDescriptor = function() {
  throw 1;
};
let names = Object.getOwnPropertyNames(p),
  syms = Object.getOwnPropertySymbols(p);
let d = Object.getOwnPropertyDescriptors(p),
  keys = Object.keys(p),
  pairs = Object.entries(p);
names.length === 3 && names[0] === "b" && names[1] === "a" && names[2] === "x"
  && syms.length === 1 && syms[0] === k
  && d[k].value === 3 && d.a.value === 1 && !Object.hasOwn(d, "x")
  && keys.length === 2 && keys[0] === "b" && keys[1] === "a"
  && pairs.length === 1 && pairs[0][1] === 2
  && trace === "KKKSbaxKbaxKbGax";
