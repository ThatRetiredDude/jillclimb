var b = new SharedArrayBuffer(2, { maxByteLength: 4 }), a = new Uint8Array(b);
var t = b.slice({
  valueOf: function() {
    b.grow(4);
    a[1] = 15;
    return -1;
  },
});
t instanceof SharedArrayBuffer && !t.growable && t.byteLength === 1
  && new Uint8Array(t)[0] === 15;
