const row = {
  length: 1,
  get 0() {
    return 42;
  },
  pop: Array.prototype.pop,
};
row.pop() === 42 && row.length === 0 && !(0 in row);
