const Original = TypeError;
TypeError = function() {
  throw 42;
};
let reads = 0, closes = 0, previous;
const input = new Proxy(
  {},
  {
    get() {
      ++reads;
      throw 1;
    },
  },
);
const receiver = {
  get next() {
    ++reads;
    throw 2;
  },
  get return() {
    ++closes;
    throw 3;
  },
};
const roles = {
  every: "predicate",
  some: "predicate",
  filter: "predicate",
  find: "predicate",
  map: "mapper",
  flatMap: "mapper",
  forEach: "procedure",
  reduce: "reducer",
};
Object.defineProperty(Original.prototype, "message", {
  set() {
    ++reads;
  },
});
let count = 0;
for (const name of Object.keys(roles)) {
  for (const bad of [input, undefined, Symbol()]) {
    try {
      Iterator.prototype[name].call(receiver, bad);
    } catch (error) {
      if (
        Object.getPrototypeOf(error) !== Original.prototype
        || error === previous
      )
        throw 4;
      const d = Object.getOwnPropertyDescriptor(error, "message");
      if (
        d.enumerable || !d.writable || !d.configurable
        || d.value !== roles[name] + " must be a function"
      )
        throw 5;
      previous = error;
      ++count;
    }
  }
}
reads === 0 && closes === 24 && count === 24;
