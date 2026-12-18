var b = new ArrayBuffer(4, { maxByteLength: 8 });
var a = new Uint8Array(b);
a.set([4, 3, 2, 1]);
var same = a.sort(function(x, y) {
  b.resize(2);
  return x - y;
});
var moved,
  copy = a.toSorted(function(x, y) {
    moved = b.transfer();
    return y - x;
  });
same === a && a.length === 0 && copy.toHex() === "0201"
  && new Uint8Array(moved).toHex() === "0102";
