let reason = {}, reads = 0;
function fail() {
  throw reason;
}
function probe(consume, step, expected) {
  reads = 0;
  let n = 0,
    seq = {
      [Symbol.iterator]() {
        return this;
      },
      next() {
        return n++ === 0 ? step() : { done: true };
      },
      get return() {
        reads++;
        throw 2;
      },
    };
  try {
    consume(seq, fail);
  } catch (e) {
    return n === 1 && e === reason && reads === expected;
  }
  return false;
}
probe(Object.fromEntries, fail, 0)
  && probe(Object.fromEntries, () => ({
    get done() {
      throw reason;
    },
  }), 0)
  && probe(Object.fromEntries, () => ({
    get value() {
      throw reason;
    },
  }), 0)
  && probe(Object.fromEntries, () => ({
    value: {
      get 0() {
        throw reason;
      },
    },
  }), 1)
  && probe(Object.fromEntries, () => ({
    value: {
      get 1() {
        throw reason;
      },
    },
  }), 1)
  && probe(Map.groupBy, () => ({ value: 1 }), 1)
  && probe(Object.groupBy, () => ({ value: 1 }), 1);
