var b = new ArrayBuffer(6, { maxByteLength: 9 }), a = new Uint8Array(b);
a[2] = 17;
var t = b.slice({
  valueOf: function() {
    b.resize(3);
    return -4;
  },
}, -1);
t.byteLength === 3 && !t.resizable && new Uint8Array(t)[0] === 17
  && new Uint8Array(t)[1] === 0
  && b.slice(0, { valueOf: () => undefined }).byteLength === 0;
