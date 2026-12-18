const raw = Object.create(null), marker = {};
let trace = "", fail = false, proto = 1;
const inner = new Proxy(raw, {
  isExtensible(t) {
    trace += "e";
    if (fail) throw marker;
    return Reflect.isExtensible(t);
  },
  getPrototypeOf(t) {
    trace += "p";
    return Reflect.getPrototypeOf(t);
  },
});
const outer = new Proxy(inner, {
  getPrototypeOf() {
    trace += "g";
    return proto;
  },
  setPrototypeOf() {
    trace += "s";
    return 1;
  },
  isExtensible() {
    trace += "i";
    return false;
  },
  preventExtensions() {
    trace += "n";
    return true;
  },
});
function reject(op, reason, order) {
  trace = "";
  try {
    Reflect[op](outer, marker);
  } catch (e) {
    return trace === order && e instanceof TypeError
      && e.message.startsWith("Proxy " + op + ":")
      && e.message.includes(reason);
  }
  return false;
}
if (
  !reject("getPrototypeOf", "object or null", "g")
  || !reject("isExtensible", "extensibility", "ie")
  || !reject("preventExtensions", "extensible", "ne")
) throw 1;
proto = marker;
trace = "";
if (Reflect.getPrototypeOf(outer) !== marker || trace !== "ge") throw 2;
Object.preventExtensions(raw);
if (
  !reject("getPrototypeOf", "non-extensible", "gep")
  || !reject("setPrototypeOf", "non-extensible", "sep")
  || !Reflect.setPrototypeOf(outer, null)
) throw 3;
fail = true;
trace = "";
let thrown;
try {
  Reflect.getPrototypeOf(outer);
} catch (e) {
  thrown = e;
}
thrown === marker && trace === "ge";
