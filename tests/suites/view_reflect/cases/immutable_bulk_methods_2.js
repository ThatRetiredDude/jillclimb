var a = new Int8Array(0),
  r = new Uint8Array(new ArrayBuffer(0).transferToImmutable()),
  o = {};
o[Symbol.species] = function() {
  return r;
};
a.constructor = o;
var n = 0;
try {
  a.filter(() => true);
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  a.map(() => 4);
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  a.slice();
} catch (e) {
  if (e instanceof TypeError) n++;
}
n === 3 && a.subarray() === r;
