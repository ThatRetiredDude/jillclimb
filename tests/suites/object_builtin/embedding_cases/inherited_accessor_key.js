let log = "",
  set = v => {},
  key = {
    toString() {
      log += "k";
      return "x";
    },
  };
let parent = new Proxy(
  {},
  {
    getOwnPropertyDescriptor(t, k) {
      log += k;
      return { set, configurable: true };
    },
  },
);
let child = new Proxy(
  {},
  {
    getPrototypeOf() {
      log += "p";
      return parent;
    },
  },
);
Object.getOwnPropertyDescriptor(child, key) === undefined && log === "k"
  && Object.prototype.__lookupSetter__.call(child, key) === set
  && log === "kkpx";
