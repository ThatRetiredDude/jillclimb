const Type = TypeError;
TypeError = function() {
  throw 42;
};
const raw = {}, key = Symbol("secret-name"), marker = {};
const poison = {
  [Symbol.toPrimitive]() {
    throw marker;
  },
};
let trace = "", answer = poison, previous;
const inner = new Proxy(raw, {
  getOwnPropertyDescriptor(t, k) {
    trace += "d";
    return Reflect.getOwnPropertyDescriptor(t, k);
  },
  isExtensible() {
    throw marker;
  },
});
const outer = new Proxy(inner, {
  get(t, k) {
    trace += "g";
    if (k === key) Object.defineProperty(raw, key, { value: -0 });
    return answer;
  },
  set() {
    trace += "s";
    return poison;
  },
  has() {
    trace += "h";
    return 0;
  },
  deleteProperty() {
    trace += "r";
    return poison;
  },
});
function reject(op, property, reason, order) {
  trace = "";
  try {
    Reflect[op](outer, property, poison);
  } catch (e) {
    if (Object.getPrototypeOf(e) !== Type.prototype || e === previous)
      return false;
    previous = e;
    const d = Object.getOwnPropertyDescriptor(e, "message");
    return trace === order && d.writable && d.configurable && !d.enumerable
      && d.value.startsWith("Proxy " + op + ":") && d.value.includes(reason)
      && !d.value.includes("secret-name");
  }
  return false;
}
answer = +0;
if (
  !reject("get", key, "frozen property", "gd")
  || !reject("set", key, "frozen property", "sd")
  || !reject("has", key, "non-configurable", "hd")
  || !reject("deleteProperty", key, "non-configurable", "rd")
) throw 1;
if (!Reflect.set(outer, key, -0)) throw 2;
Object.defineProperty(raw, "secret-name", { get: undefined, set: undefined });
answer = poison;
if (
  !reject("get", "secret-name", "without a getter", "gd")
  || !reject("set", "secret-name", "no setter", "sd")
) throw 3;
answer = undefined;
Reflect.get(outer, "secret-name") === undefined;
