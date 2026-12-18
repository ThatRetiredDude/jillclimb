var b = new ArrayBuffer(1, { maxByteLength: 4 }), a = new Uint8Array(b);
var t = b.transfer({
  valueOf: function() {
    b.resize(2);
    a[1] = 42;
    return 3;
  },
});
b.detached && a.length === 0 && t.resizable && t.maxByteLength === 4
  && t.byteLength === 3 && new Uint8Array(t)[1] === 42
  && new Uint8Array(t)[2] === 0
  && t.transferToFixedLength({ valueOf: () => undefined }).byteLength === 0;
