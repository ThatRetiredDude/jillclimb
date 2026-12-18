let count = 0,
  closed = 0,
  bad = {
    valueOf: function() {
      throw 7;
    },
  };
let iter = {
  next: function() {
    return { value: ++count === 1 ? NaN : bad };
  },
  return: function() {
    closed += this === iter ? 1 : 10;
    throw 9;
  },
};
iter[Symbol.iterator] = function() {
  return this;
};
try {
  Math.sumPrecise(iter);
  false;
} catch (e) {
  count === 2 && closed === 1 && e instanceof TypeError;
}
