var b = new ArrayBuffer(4, { maxByteLength: 8 }), a = new Uint8Array(b);
a[1] = 5;
var o = {};
a.constructor = o;
o[Symbol.species] = function(n) {
  if (n !== 3) throw n;
  b.resize(2);
  return new Int8Array([2, 7, 8]);
};
var r = a.slice(1);
r[0] === 5 && r[1] === 7 && r[2] === 8;
