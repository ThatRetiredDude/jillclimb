let k = Symbol(), trace = "", attrs = { value: 1 }, t = { x: 1, deleted: 2 };
t[k] = 3;
let props = new Proxy(t, {
  ownKeys() {
    trace += "K";
    return ["x", "deleted", k];
  },
  getOwnPropertyDescriptor(t, p) {
    trace += "D";
    return Reflect.getOwnPropertyDescriptor(t, p);
  },
  get(t, p, r) {
    if (r !== props) throw 1;
    trace += "G";
    if (p === k) attrs.value = 2;
    Reflect.deleteProperty(t, "deleted");
    return attrs;
  },
});
let dest = {},
  proxy = new Proxy(dest, {
    defineProperty(t, p, d) {
      trace += "W";
      return Reflect.defineProperty(t, p, d);
    },
  });
Object.defineProperties(proxy, props) === proxy && trace === "KDGDDGWW"
  && dest.x === 1 && dest[k] === 2 && !Object.hasOwn(dest, "deleted");
