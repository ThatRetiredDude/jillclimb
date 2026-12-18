var t = new Int8Array(11),
  v = {
    valueOf() {
      throw 1;
    },
  },
  dest = {},
  log = "";
var r = new Proxy(dest, {
  set() {
    throw 2;
  },
  getOwnPropertyDescriptor(obj, k) {
    log += "G" + k;
    return Reflect.getOwnPropertyDescriptor(obj, k);
  },
  defineProperty(obj, k, d) {
    log += "D" + k;
    if (!d.enumerable || !d.configurable || !d.writable) throw 3;
    return Reflect.defineProperty(obj, k, d);
  },
});
Reflect.set(t, 10, v, r) && log === "G10D10" && dest[10] === v && t[10] === 0;
