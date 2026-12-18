var b = new SharedArrayBuffer(0), n = 0;
b.constructor = {};
b.constructor[Symbol.species] = function() {
  return b;
};
try {
  b.slice();
} catch (e) {
  if (e instanceof TypeError) n++;
}
b.constructor[Symbol.species] = ArrayBuffer;
try {
  b.slice();
} catch (e) {
  if (e instanceof TypeError) n++;
}
n === 2;
