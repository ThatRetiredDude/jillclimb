let count = 0, mark = {}, closed = false;
let iter = {
  next: function() {
    return {
      get value() {
        if (++count === 2) throw mark;
        return Infinity;
      },
    };
  },
  get return() {
    closed = true;
    throw 7;
  },
};
iter[Symbol.iterator] = function() {
  return this;
};
try {
  Math.sumPrecise(iter);
  false;
} catch (e) {
  e === mark && count === 2 && !closed;
}
