let order = 0;
const a = [0, 1, 2];
Object.defineProperty(a, "constructor", {
  get: function() {
    throw 99;
  },
});
Object.defineProperty(a, "0", {
  get: function() {
    order = order * 10 + 3;
    return 33;
  },
});
Object.defineProperty(a, "1", {
  get: function() {
    throw 98;
  },
});
Object.defineProperty(a, "2", {
  get: function() {
    order = order * 10 + 4;
    return 44;
  },
});
const start = {
  valueOf: function() {
    order = 1;
    return -2.9;
  },
};
const count = {
  valueOf: function() {
    order = order * 10 + 2;
    return 1;
  },
};
const b = a.toSpliced(start, count, 8, 9);
order === 1234 && b.length === 4 && b[0] === 33 && b[1] === 8
  && b[2] === 9 && b[3] === 44 && a.length === 3;
