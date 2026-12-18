const marker = {};
const iterable = {};
let n = 0;
let closed = false;
iterable[Symbol.iterator] = function() {
  return {
    next() {
      n += 1;
      if (n === 1) return { value: 42 };
      return {
        get value() {
          throw marker;
        },
      };
    },
    return() {
      closed = true;
      return {};
    },
  };
};
let caught;
try {
  AggregateError(iterable);
} catch (e) {
  caught = e;
}
const empty = AggregateError([]);
caught === marker && n === 2 && !closed
  && empty.errors.length === 0 && !Object.hasOwn(empty, "message")
  && !Object.hasOwn(empty, "cause");
