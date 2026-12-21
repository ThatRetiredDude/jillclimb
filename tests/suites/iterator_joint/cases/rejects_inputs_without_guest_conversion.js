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
  "iterator requires an object",
);
reject(
  () => Iterator.from(Symbol("hidden")),
  "iterator requires a string or object",
);
reject(
  () => Iterator.from({ [Symbol.iterator]: opaque }),
  "iterator method must be a function",
);
reject(
  () => Iterator.concat({ [Symbol.iterator]: -42 }),
  "iterator method must be a function",
);
reject(() =>
  Iterator.from({
    [Symbol.iterator]() {
      return null;
    },
  }), "iterator requires an object");
for (let zip of [Iterator.zip, Iterator.zipKeyed]) {
  reject(() => zip(0, opaque), "iterator requires an object");
  reject(() => zip([], 1), "options must be an object");
  reject(() =>
    zip(opaque, {
      mode: "custom",
      get padding() {
        calls++;
      },
    }), "invalid zip mode");
  reject(() => zip(opaque, { mode: opaque }), "invalid zip mode");
  reject(
    () => zip(opaque, { mode: "longest", padding: 23n }),
    "invalid zip padding",
  );
  for (let bad of ["\udfff", "\0", "x".repeat(256)]) {
    reject(() => zip(opaque, { mode: bad }), "invalid zip mode");
  }
}
calls === 0;
