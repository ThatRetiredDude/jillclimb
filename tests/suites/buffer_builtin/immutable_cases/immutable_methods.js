var proto = ArrayBuffer.prototype,
  b = new ArrayBuffer(4, { maxByteLength: 6 }),
  a = new Uint8Array(b);
a[1] = 9;
a[3] = 8;
Object.defineProperty(b, "constructor", {
  get: function() {
    throw 1;
  },
});
var x = b.sliceToImmutable(-3, -1),
  t = b.transferToImmutable(8),
  z = x.sliceToImmutable(),
  y = t.slice();
new Uint8Array(y)[1] = 5;
b.detached && !b.immutable && a.length === 0 && t.immutable && !t.resizable
  && t.maxByteLength === 8 && t.byteLength === 8 && !t.detached
  && new Uint8Array(t).join() === "0,9,0,8,0,0,0,0" && x.immutable
  && x.byteLength === 2 && z !== x && z.immutable && new Uint8Array(z)[0] === 9
  && !y.immutable && Object.getPrototypeOf(x) === proto
  && Object.getPrototypeOf(t) === proto;
