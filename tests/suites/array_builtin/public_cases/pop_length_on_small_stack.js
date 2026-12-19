let length = 1;
const row = {
  0: 5,
  get length() {
    return length;
  },
  set length(value) {
    length = value;
  },
  pop: Array.prototype.pop,
};
row.pop() === 5 && length === 0 && !(0 in row);
