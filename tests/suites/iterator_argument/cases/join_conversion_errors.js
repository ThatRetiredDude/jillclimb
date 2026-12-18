const original = TypeError, marker = {}, key = Symbol("secret");
TypeError = null;
let trace, previous;
function verify(value, log, message) {
  for (const element of [false, true]) {
    const source = {
      get next() {
        trace += "n";
        return function() {
          if (trace !== "n") return { done: true };
          trace += "v";
          return { value };
        };
      },
      get return() {
        trace += "r";
        throw null;
      },
    };
    trace = "";
    try {
      Iterator.prototype.join.call(source, element ? undefined : value);
      return false;
    } catch (e) {
      if (trace !== (element ? "nv" : "") + log + "r") return false;
      if (message === null) {
        if (e !== marker) return false;
      } else {
        if (e === previous || Object.getPrototypeOf(e) !== original.prototype)
          return false;
        previous = e;
        const d = Object.getOwnPropertyDescriptor(e, "message");
        if (
          d.value !== message || d.enumerable || !d.writable || !d.configurable
        )
          return false;
      }
    }
  }
  return true;
}
const symbol = "iterator join: cannot convert a symbol to text";
const invalid = "iterator join: cannot convert an object to text";
verify(key, "", symbol)
  && verify(
    {
      [Symbol.toPrimitive](hint) {
        trace += hint;
        return key;
      },
    },
    "string",
    symbol,
  )
  && verify(
    {
      [Symbol.toPrimitive]() {
        return {};
      },
    },
    "",
    invalid,
  )
  && verify({ [Symbol.toPrimitive]: 3 }, "", invalid)
  && verify(
    {
      get toString() {
        trace += "!";
        throw marker;
      },
    },
    "!",
    null,
  );
