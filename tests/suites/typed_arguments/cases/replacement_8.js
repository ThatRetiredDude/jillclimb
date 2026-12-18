var b = new ArrayBuffer(16, { maxByteLength: 16 });
var a = new BigUint64Array(b), err;
try {
  a.with(0, {
    valueOf: function() {
      b.resize(8);
      return 1n;
    },
  });
} catch (e) {
  err = e;
}
err instanceof TypeError && a.length === 1 && a[0] === 0n;
