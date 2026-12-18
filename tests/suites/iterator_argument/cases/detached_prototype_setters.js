const original = TypeError, home = Iterator.prototype, marker = {};
TypeError = function() {
  throw marker;
};
let previous, reads = 0;
for (const key of ["constructor", Symbol.toStringTag]) {
  const set = Object.getOwnPropertyDescriptor(home, key).set;
  Object.defineProperty(home, key, {
    get() {
      ++reads;
      throw marker;
    },
  });
  for (const receiver of [
    undefined,
    null,
    true,
    7,
    1n,
    "private-input",
    Symbol("private-input"),
    home,
  ]) {
    let rejected = false;
    try {
      set.call(receiver, marker);
    } catch (e) {
      const name = key === "constructor"
        ? ".constructor"
        : "[Symbol.toStringTag]";
      const reason = receiver === home
        ? name
        : receiver === undefined
        ? "undefined"
        : receiver === null
        ? "null"
        : "object";
      rejected = Object.getPrototypeOf(e) === original.prototype
        && e !== previous
        && e.message.includes(reason) && !e.message.includes("private-input");
      previous = e;
    }
    if (!rejected) throw 1;
  }
  const child = Object.create(home);
  let trace = "";
  const proxy = new Proxy(child, {
    getOwnPropertyDescriptor(t, k) {
      trace += "o";
      return Reflect.getOwnPropertyDescriptor(t, k);
    },
    defineProperty(t, k, d) {
      trace += "d";
      return Reflect.defineProperty(t, k, d);
    },
    set(t, k, v, r) {
      trace += "s";
      throw marker;
    },
  });
  if (
    set.call(proxy, marker) !== undefined || trace !== "od"
    || child[key] !== marker
  )
    throw 2;
  let thrown;
  try {
    set.call(proxy, 3);
  } catch (e) {
    thrown = e;
  }
  if (trace !== "odos" || thrown !== marker || child[key] !== marker) throw 3;
}
const stack = Object.getOwnPropertyDescriptor(Error.prototype, "stack");
let valid = false;
try {
  stack.set.call(Error.prototype, "private-input");
} catch (e) {
  valid = e instanceof original && e.message.includes("Error.prototype")
    && !e.message.includes("private-input") && stack.get.call(e) === "";
}
valid && reads === 0;
