var b = new ArrayBuffer(8, { maxByteLength: 16 }), a = new BigInt64Array(b);
a[0] = 7n;
var r = a.with(1, {
  valueOf() {
    b.resize(16);
    return 9n;
  },
});
r.length === 1 && r[0] === 7n && a[0] === 7n && a[1] === 0n;
