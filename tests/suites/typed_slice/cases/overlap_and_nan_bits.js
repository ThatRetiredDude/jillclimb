var a = new Uint16Array([11, 22, 33, 44]), o = {};
a.constructor = o;
o[Symbol.species] = function(n) {
  return new Uint16Array(a.buffer, 2, n);
};
var r = a.slice(0, 3);
a[1] === 11 && r[1] === 11 && a[3] === 11;
