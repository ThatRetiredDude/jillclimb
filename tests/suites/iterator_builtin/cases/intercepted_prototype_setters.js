let log = "";
const define = Reflect.defineProperty;
Reflect.defineProperty = Reflect.set = Reflect.getOwnPropertyDescriptor = null;
for (const key of ["constructor", Symbol.toStringTag]) {
  const d = Object.getOwnPropertyDescriptor(Iterator.prototype, key);
  const target = {};
  const proxy = new Proxy(target, {
    getOwnPropertyDescriptor(t, k) {
      if (t !== target || k !== key) throw "wrong lookup";
      log += "g";
      return Object.getOwnPropertyDescriptor(t, k);
    },
    defineProperty(t, k, attrs) {
      if (
        t !== target || k !== key || attrs.value !== 7
        || !attrs.writable || !attrs.enumerable || !attrs.configurable
      ) throw "wrong definition";
      log += "d";
      return define(t, k, attrs);
    },
    set(t, k, v, receiver) {
      if (t !== target || k !== key || v !== 9 || receiver !== proxy)
        throw "wrong set";
      log += "s";
      return false;
    },
  });
  if (d.set.call(proxy, 7) !== undefined || target[key] !== 7)
    throw "define failed";
  try {
    d.set.call(proxy, 9);
  } catch (e) {
    if (e instanceof TypeError) log += "e";
  }
}
log === "gdgsegdgse";
