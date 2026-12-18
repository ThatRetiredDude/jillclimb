var a = new Uint32Array([1, 2, 3]), o = {};
a.constructor = o;
o[Symbol.species] = function(n) {
  return a;
};
try {
  a.map(function(x, i) {
    if (i === 1) throw 4;
    return 8;
  });
  false;
} catch (e) {
  e === 4 && a[0] === 8 && a[1] === 2;
}
