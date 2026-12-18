let n = 0;
let a = {
  valueOf: function() {
    n = 1;
    return 4;
  },
};
let b = {
  valueOf: function() {
    n += 2;
    return "17";
  },
};
BigInt.asUintN(a, b) === 1n && n === 3;
