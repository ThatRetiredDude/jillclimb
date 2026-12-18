const sym = Symbol("key"), reason = {};
function make(group, fail) {
  let i = 0, trace = "";
  const it = {
    [Symbol.iterator]() {
      return this;
    },
    next() {
      if (++i === 4) return { done: true };
      return { value: group ? i : [key, i] };
    },
    return() {
      trace += "wrong";
    },
  };
  const key = {
    [Symbol.toPrimitive](hint) {
      trace += hint + i;
      it.next = null;
      if (i !== 2) return sym;
      if (!fail) return "__proto__";
      Object.defineProperty(it, "return", {
        get() {
          trace += "get";
          return function() {
            if (this === it) trace += "close";
            throw 8;
          };
        },
      });
      throw reason;
    },
  };
  return () => {
    try {
      const r = group ? Object.groupBy(it, () => key) : Object.fromEntries(it);
      return !fail && trace === "string1string2string3"
        && Object.hasOwn(r, "__proto__")
        && (group
          ? Object.getPrototypeOf(r) === null && r[sym].join() === "1,3"
            && r.__proto__[0] === 2
          : Object.getPrototypeOf(r) === Object.prototype && r[sym] === 3
            && r.__proto__ === 2);
    } catch (e) {
      return fail && e === reason && trace === "string1string2getclose";
    }
  };
}
const checks = [
  make(true, true),
  make(false, true),
  make(true, false),
  make(false, false),
];
