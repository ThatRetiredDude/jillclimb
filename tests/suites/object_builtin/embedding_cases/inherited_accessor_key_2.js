let child = new Proxy(
  {},
  {
    getPrototypeOf() {
      return null;
    },
  },
);
Object.prototype.__lookupGetter__.call(child, "x") === undefined;
