var log = 0;
var a = {
  toString: function() {
    log = 1;
    return 122n;
  },
};
var b = {
  valueOf: function() {
    log = log * 10 + 2;
    return 3;
  },
};
parseInt(a, b) === 17 && log === 12;
