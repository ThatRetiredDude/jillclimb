const Type = TypeError, key = Symbol("private-key");
TypeError = null;
const poison = new Proxy(
  {},
  {
    get() {
      throw 1;
    },
  },
);
Object.defineProperty(Type.prototype, "message", {
  get() {
    throw 2;
  },
});
let previous;
function verify(target, update, get, define) {
  const proxy = new Proxy(target, {
    getOwnPropertyDescriptor() {
      return update;
    },
    defineProperty() {
      return true;
    },
  });
  for (const op of ["getOwnPropertyDescriptor", "defineProperty"]) {
    try {
      Reflect[op](proxy, key, update);
      return false;
    } catch (e) {
      if (e === previous || Object.getPrototypeOf(e) !== Type.prototype)
        return false;
      previous = e;
      const d = Object.getOwnPropertyDescriptor(e, "message");
      const reason = op === "defineProperty" ? define : get;
      if (
        d.enumerable || !d.writable || !d.configurable
        || !d.value.includes(op) || !d.value.includes(reason)
        || d.value.includes("private-key")
      ) return false;
    }
  }
  return true;
}
const fixed = { value: poison, configurable: false };
const open = Object.defineProperty({}, key, { configurable: true });
const writable = Object.defineProperty({}, key, { writable: true });
const locked = Object.defineProperty({}, key, { value: -0 });
verify(Object.preventExtensions({}), fixed, "non-extensible", "non-extensible")
  && verify({}, fixed, "missing", "was not created")
  && verify(open, fixed, "configurable", "still configurable")
  && verify(writable, { writable: false }, "still writable", "still writable")
  && verify(
    locked,
    { value: +0 },
    "descriptor conflicts",
    "descriptor conflicts",
  );
