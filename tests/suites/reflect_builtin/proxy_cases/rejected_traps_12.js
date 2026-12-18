let p = new Proxy(
  {},
  {
    defineProperty(t, k, d) {
      d.configurable = true;
      return true;
    },
  },
);
Reflect.defineProperty(p, "x", { configurable: false });
