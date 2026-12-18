var log = 0;
var a = {
  toString: function() {
    throw 23;
  },
};
var b = {
  valueOf: function() {
    log = 1;
    return 16;
  },
};
try {
  parseInt(a, b);
} catch (e) {
  log === 0 && e === 23;
}
