var b = new ArrayBuffer(12, { maxByteLength: 16 });
var t = new Uint32Array(b);
var d = new DataView(b, 4, 4);
d.setUint32(0, 0x11223344, true);
b.resize(6);
var other = new ArrayBuffer(4);
var old = new DataView(other);
var moved = other.transfer();
Promise.resolve(0).then(function() {
  b.resize(16);
  d.setUint16(2, 0xabcd, true);
});
