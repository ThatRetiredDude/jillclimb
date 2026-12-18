const proto = TypeError.prototype;
const p = String.prototype;
const errors = new Set();
let effects = 0;
Object.defineProperty(proto, "message", {
  get() {
    ++effects;
    throw 1;
  },
  set(value) {
    ++effects;
    throw value;
  },
});
TypeError = function() {
  ++effects;
};
const arg = new Proxy(
  {},
  {
    get() {
      ++effects;
      throw 17;
    },
  },
);
for (const method of [p[Symbol.iterator], p.at, p.split, p.replaceAll]) {
  for (const receiver of [null, undefined]) {
    try {
      method.call(receiver, arg, arg);
    } catch (e) {
      const d = Object.getOwnPropertyDescriptor(e, "message");
      if (
        Object.getPrototypeOf(e) === proto
        && d && d.writable && d.configurable && !d.enumerable
        && d.value === String(receiver) + " cannot be converted to an object"
      )
        errors.add(e);
    }
  }
}
effects === 0 && errors.size === 8
  && String.call(null, undefined) === "undefined"
  && p.trim.call({
    toString() {
      return null;
    },
  }) === "null";
