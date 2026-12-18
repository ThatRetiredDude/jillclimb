var a = new Uint8Array([8, 7, 6, 5]), o = {};
a.constructor = o;
o[Symbol.species] = function(n) {
  return new Uint16Array(a.buffer, 0, n);
};
var r = a.slice(0, 2);
r[0] === 8 && r[1] === 0;
