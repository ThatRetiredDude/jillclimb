var log = 0;
var b = {
  valueOf: function() {
    log = 1;
    return 10;
  },
};
try {
  parseInt(Symbol(), b);
} catch (e) {
  log === 0 && e instanceof TypeError;
}
