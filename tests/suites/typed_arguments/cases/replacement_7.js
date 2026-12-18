var b = new ArrayBuffer(16, { maxByteLength: 16 });
var a = new Float64Array(b);
var r = a.with(0, {
  valueOf: function() {
    b.resize(8);
    return 1;
  },
});
r.length === 2 && r[0] === 1 && Number.isNaN(r[1]);
