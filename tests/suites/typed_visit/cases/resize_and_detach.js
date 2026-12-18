var b = new ArrayBuffer(3, { maxByteLength: 5 });
var a = new Uint8Array(b), out = "";
a.forEach(function(x, i) {
  out += x;
  if (i === 0) b.resize(1);
  if (i === 1) {
    b.resize(5);
    a[2] = 7;
  }
});
out === "0undefined7";
