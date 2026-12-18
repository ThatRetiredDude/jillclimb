var d = new DataView(new ArrayBuffer(4));
function f(n) {
  d.setUint32(0, {
    valueOf: function() {
      return n ? f(n - 1) + 1 : 0;
    },
  });
  return d.getUint32(0);
}
f(40) === 40;
