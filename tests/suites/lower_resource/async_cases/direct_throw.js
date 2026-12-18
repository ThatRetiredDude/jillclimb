let events = 0;
const reason = {};
const item = {
  [Symbol.asyncDispose]() {
    events = 10 * events + this.v;
    throw reason;
  },
  get [Symbol.dispose]() {
    throw 9;
  },
};
try {
  using a = {
    [Symbol.dispose]() {
      events = 10 * events + 3;
    },
  };
  await using b = item;
  events = 1;
  b.v = 2;
  item[Symbol.asyncDispose] = null;
  throw 7;
} catch (e) {
  globalThis.result = events === 123 && e.error === reason
    && e.suppressed === 7;
}
