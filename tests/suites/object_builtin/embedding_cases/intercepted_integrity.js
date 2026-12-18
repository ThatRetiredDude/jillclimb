let log = "",
  t = { x: 1 },
  p = new Proxy(t, {
    preventExtensions(t) {
      log += "p";
      return Reflect.preventExtensions(t);
    },
    isExtensible(t) {
      log += "i";
      return Reflect.isExtensible(t);
    },
    ownKeys(t) {
      log += "k";
      return Reflect.ownKeys(t);
    },
    getOwnPropertyDescriptor(t, k) {
      log += "g";
      return Reflect.getOwnPropertyDescriptor(t, k);
    },
    defineProperty(t, k, d) {
      log += Object.hasOwn(d, "writable") ? "f" : "s";
      return Reflect.defineProperty(t, k, d);
    },
  });
Object.seal(p) === p && Object.freeze(p) === p && Object.isFrozen(p)
  && log === "pkspkgfikg" && !Reflect.set(t, "x", 2);
