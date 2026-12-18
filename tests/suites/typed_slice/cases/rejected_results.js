var a = new Uint8Array([1, 2]), n = 0, o = {};
a.constructor = o;
function check(f) {
  o[Symbol.species] = f;
  try {
    a.slice();
  } catch (e) {
    if (e instanceof TypeError) n++;
  }
}
check(() => a);
check(function() {
  return {};
});
check(BigInt64Array);
check(function() {
  return new Uint32Array(1);
});
check(function() {
  var b = new Uint8Array(2);
  b.buffer.transfer();
  return b;
});
n === 5;
