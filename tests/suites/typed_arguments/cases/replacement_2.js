var b = new ArrayBuffer(1, { maxByteLength: 2 });
var a = new Uint8Array(b);
var r = a.with(1, {
  valueOf: function() {
    b.resize(2);
    return 9;
  },
});
r.length === 1 && r[0] === 0 && a[1] === 0;
