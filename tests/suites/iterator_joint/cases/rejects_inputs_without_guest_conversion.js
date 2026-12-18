const T = TypeError;
TypeError = function() {
  throw 1;
};
let calls = 0;
const opaque = new Proxy(
  {},
  {
    get() {
      calls++;
      throw 2;
    },
  },
);
function reject(op, message) {
  try {
    op();
    throw 3;
  } catch (e) {
    if (!(e instanceof T) || e.message !== message) throw 4;
    const d = Object.getOwnPropertyDescriptor(e, "message");
    if (!d.writable || !d.configurable || d.enumerable || d.value !== message)
      throw 5;
  }
}
reject(
  () => Iterator.concat([], Symbol.match),
  "Symbol(Symbol.match) is not an object",
);
reject(
  () => Iterator.from(Symbol("hidden")),
  "symbol is not a string or an object",
);
reject(
  () => Iterator.from({ [Symbol.iterator]: opaque }),
  "object is not a function",
);
reject(
  () => Iterator.concat({ [Symbol.iterator]: -42 }),
  "-42 is not a function",
);
reject(() =>
  Iterator.from({
    [Symbol.iterator]() {
      return null;
    },
  }), "null is not an object");
for (let zip of [Iterator.zip, Iterator.zipKeyed]) {
  reject(() => zip(0, opaque), "0 is not an object");
  reject(() => zip([], 1), "options must be an object");
  reject(() =>
    zip(opaque, {
      mode: "custom",
      get padding() {
        calls++;
      },
    }), "custom is not a valid zip mode");
  reject(() => zip(opaque, { mode: opaque }), "object is not a valid zip mode");
  reject(
    () => zip(opaque, { mode: "longest", padding: 23n }),
    "bigint is not valid padding for zip",
  );
  for (let bad of ["\udfff", "\0", "x".repeat(256)]) {
    reject(() => zip(opaque, { mode: bad }), "string is not a valid zip mode");
  }
}
calls === 0;
