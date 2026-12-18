const b = new ArrayBuffer(16, { maxByteLength: 24 }), a = new BigInt64Array(b);
a[0] = 11n;
a[1] = 12n;
const r = a.with(-2.9, {
  valueOf() {
    b.resize(24);
    return 42n;
  },
});
r.length === 2 && r[0] === 42n && r[1] === 12n && a.length === 3
  && a[0] === 11n;
