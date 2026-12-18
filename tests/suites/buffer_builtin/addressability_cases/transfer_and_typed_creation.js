const b = new ArrayBuffer(1, { maxByteLength: 255 }), a = new Uint8Array(b);
a[0] = 17;
b.resize(255);
const s = new SharedArrayBuffer(0, { maxByteLength: 255 });
s.grow(255);
function range(f) {
  try {
    f();
  } catch (e) {
    return e instanceof RangeError;
  }
  return false;
}
range(() => b.transferToFixedLength(256)) && !b.detached && a[0] === 17
  && a.length === 255 && s.byteLength === 255
  && new Uint16Array(127).byteLength === 254
  && range(() => new Uint16Array(128))
  && range(() => Uint32Array.from({ length: 64 }));
