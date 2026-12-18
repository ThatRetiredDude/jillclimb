var a = new Uint8Array(1);
var n = 350;
var v = {
  valueOf: function() {
    if (n > 0) {
      n = n - 1;
      a[0] = v;
    }
    return 17;
  },
};
a[0] = v;
a[0] === 17 && n === 0;
