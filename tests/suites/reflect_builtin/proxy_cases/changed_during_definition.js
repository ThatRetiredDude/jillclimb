let t = {},
  log = "",
  k = {
    toString() {
      log += "k";
      return 324179;
    },
  };
let d = {
  get value() {
    log += "v";
    t[324179] = 1;
    Object.preventExtensions(t);
    return 2;
  },
};
Object.defineProperty(t, k, d) === t && log === "kv" && t[324179] === 2
  && Reflect.getOwnPropertyDescriptor(t, 324179).writable;
