let p = new Proxy(
  {},
  {
    defineProperty(t, k, d) {
      let keys = Reflect.ownKeys(d);
      return Reflect.getPrototypeOf(d) === Object.prototype && keys.length === 4
        && keys[0] === "get" && keys[1] === "set"
        && keys[2] === "enumerable" && keys[3] === "configurable";
    },
  },
);
Reflect.defineProperty(p, "x", {
  configurable: true,
  enumerable: true,
  get() {},
  set(v) {},
});
