try {
  new SharedArrayBuffer(1, { maxByteLength: 256 });
} catch (e) {
  e instanceof RangeError;
}
