var b = new ArrayBuffer(6, { maxByteLength: 9 });
var t = b.slice(4, {
  valueOf: function() {
    b.resize(1);
    return 6;
  },
});
t.byteLength === 2 && new Uint8Array(t)[0] === 0;
