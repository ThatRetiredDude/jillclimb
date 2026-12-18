var b = new ArrayBuffer(4, { maxByteLength: 8 }), a = new Uint8Array(b);
a.set([1, 2, 3, 4]);
var n = 0;
var first = a.join({
  toString: function() {
    b.resize(2);
    a[1] = 7;
    return "-";
  },
});
var sep = {
  toString: function() {
    n++;
    b.transfer();
    return "*";
  },
};
var second = a.join(sep);
try {
  a.join(sep);
  false;
} catch (e) {
  e instanceof TypeError && n === 1 && first === "1-7--" && second === "*";
}
