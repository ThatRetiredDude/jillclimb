var b = new ArrayBuffer(1, { maxByteLength: 2 }),
  a = new Uint8Array(b, 0, 1),
  err;
try {
  a.with(0, {
    valueOf() {
      b.resize(0);
      return 9;
    },
  });
} catch (e) {
  err = e;
}
err instanceof RangeError;
