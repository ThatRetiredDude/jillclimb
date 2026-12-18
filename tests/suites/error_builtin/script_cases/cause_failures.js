let failures = 0;
const reason = {};
const list = {
  get [Symbol.iterator]() {
    throw "early";
  },
};
const fail = () => {
  throw reason;
};
for (const traps of [{ has: fail }, { has: () => true, get: fail }]) {
  try {
    new AggregateError(list, "message", new Proxy({}, traps));
  } catch (e) {
    if (e === reason) ++failures;
  }
}
failures === 2;
