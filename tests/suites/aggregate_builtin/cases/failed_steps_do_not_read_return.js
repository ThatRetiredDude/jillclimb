const marker = {};
let caught = 0, reads = 0;
function fail() {
  throw marker;
}
for (const next of [
  fail,
  () => ({
    get done() {
      throw marker;
    },
  }),
  () => ({
    get value() {
      throw marker;
    },
  }),
]) {
  const iterator = {
    [Symbol.iterator]() {
      return this;
    },
    next,
    get return() {
      reads++;
      return fail;
    },
  };
  try {
    AggregateError(iterator);
  } catch (e) {
    if (e === marker) caught++;
  }
}
caught === 3 && reads === 0;
