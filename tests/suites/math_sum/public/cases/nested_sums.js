function sum(n) {
  let i = 0,
    iter = {
      next: function() {
        if (++i === 1) return { value: 1e100 };
        if (i === 2) return { value: n === 0 ? 1 : sum(n - 1) + 1 };
        if (i === 3) return { value: -1e100 };
        return { done: true };
      },
    };
  iter[Symbol.iterator] = function() {
    return this;
  };
  return Math.sumPrecise(iter);
}
try {
  sum(100);
} catch (e) {
  0;
}
