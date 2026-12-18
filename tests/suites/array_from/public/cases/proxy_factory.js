var log = "",
  raw = {},
  src = new Proxy(
    {},
    {
      has() {
        throw 1;
      },
      get(t, k, r) {
        if (r !== src) throw 2;
        if (k === Symbol.iterator) {
          log += "I";
          return null;
        }
        if (k === "length") {
          log += "L";
          return 1;
        }
        if (k === "0") {
          log += "G";
          return 42;
        }
        throw 3;
      },
    },
  );
var dest = new Proxy(raw, {
  defineProperty(t, k, d) {
    if (k !== "0" || !d.writable || !d.configurable || !d.enumerable) throw 4;
    log += "D";
    t[k] = d.value;
    return true;
  },
  set(t, k, v, r) {
    if (k !== "length" || r !== dest) throw 5;
    log += "S";
    t[k] = v;
    return true;
  },
});
function C(n) {
  if (n !== 1) throw 6;
  log += "C";
  return dest;
}
function fail() {
  throw 7;
}
Reflect.get = fail;
Reflect.defineProperty = fail;
Reflect.set = fail;
var a = Array.from.call(C, src);
var from = raw[0];
var b = Array.of.call(C, 20);
a === dest && b === dest && from === 42 && raw[0] === 20
  && raw.length === 1 && log === "ILCGDSCDS";
