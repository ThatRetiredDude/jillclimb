var a = new Int8Array([7]), o = {}, n = 140;
a.constructor = o;
o[Symbol.species] = function(k) {
  if (!n) return new Int8Array(k);
  n--;
  return a.slice();
};
var b = a.slice();
n === 0 && b !== a && b[0] === 7;
