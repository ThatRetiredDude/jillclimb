var i = 120;
var a = {
  valueOf: function() {
    i -= 1;
    if (i === 0) return 1n;
    return Number(a) + 1;
  },
};
try {
  Number(a);
} catch (e) {
  0;
}
