var a = new Uint8Array(2), o = {};
a.constructor = o;
o[Symbol.species] = function(n) {
  a.buffer.transfer();
  return new Int8Array(n);
};
try {
  a.slice();
  false;
} catch (e) {
  e instanceof TypeError;
}
