var b = new ArrayBuffer(3, { maxByteLength: 4 }),
  a = new Uint8Array(b),
  log = "";
a[0] = 9;
var r = a.map(function(x, i) {
  log += x;
  if (i === 0) b.resize(1);
  if (i === 1) {
    b.resize(4);
    a[2] = 7;
  }
  return x;
});
r.length === 3 && r[0] === 9 && r[1] === 0 && r[2] === 7
  && log === "9undefined7";
