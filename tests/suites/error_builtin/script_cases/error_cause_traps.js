let log = "", count = 0;
const reason = {};
const options = Object.create(new Proxy(
  {},
  {
    has(target, key) {
      if (key !== "cause") throw 1;
      log += "h";
      if (++count === 3)
        Object.defineProperty(options, key, { value: undefined });
      return count > 1;
    },
    get(target, key, receiver) {
      if (key !== "cause" || receiver !== options) throw 2;
      log += "g";
      return reason;
    },
  },
));
const message = {
  toString() {
    log += "m";
    return "text";
  },
};
const list = {
  [Symbol.iterator]() {
    log += "i";
    return [reason].values();
  },
};
Reflect.has = Reflect.get = function() {
  throw 3;
};
const a = new RangeError(message, options);
const b = AggregateError(list, message, options);
const c = TypeError(undefined, options);
const desc = Object.getOwnPropertyDescriptor(c, "cause");
log === "mhmhgih" && !Object.hasOwn(a, "cause")
  && b.cause === reason && b.errors[0] === reason && b.message === "text"
  && desc.value === undefined && desc.configurable && desc.writable
  && !desc.enumerable;
