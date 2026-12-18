var b = new ArrayBuffer(4, { maxByteLength: 8 }), a = new Uint8Array(b);
a[1] = 7;
var r = a.slice({
  valueOf: function() {
    b.resize(2);
    return 1;
  },
});
r.length === 3 && r[0] === 7 && r[2] === 0;
