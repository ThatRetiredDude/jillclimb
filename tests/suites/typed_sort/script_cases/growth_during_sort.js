var b = new ArrayBuffer(6, { maxByteLength: 10 });
var a = new Uint16Array(b, 2), whole = new Uint16Array(b);
whole.set([17, 9, 3]);
a.sort(function(x, y) {
  b.resize(10);
  whole[4] = 12;
  return x - y;
});
whole[0] === 17 && a[0] === 3 && a[1] === 9 && a[2] === 0 && a[3] === 12;
