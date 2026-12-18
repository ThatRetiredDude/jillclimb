var b = new ArrayBuffer(0, { maxByteLength: 2 }), a = new Uint8Array(b), err;
var v = {
  valueOf() {
    b.resize(2);
    return 9;
  },
};
var r = a.with(-0.5, v);
b.resize(0);
try {
  a.with(-1, v);
} catch (e) {
  err = e;
}
r.length === 0 && err instanceof RangeError && a.length === 2;
