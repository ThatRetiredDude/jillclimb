var a = new Int32Array(new SharedArrayBuffer(4));
try {
  Atomics.waitAsync(a, 0, 0, Number.MAX_VALUE).async;
} catch (e) {
  false;
}
