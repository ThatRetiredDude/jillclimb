var a = new Uint8Array(new ArrayBuffer(0, { maxByteLength: 1 }));
var err;
try {
  Object.seal(a);
} catch (e) {
  err = e;
}
err instanceof TypeError && Object.isExtensible(a) && !Object.isSealed(a);
