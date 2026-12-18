var a = new BigInt64Array([7n, 8n]), target = new BigInt64Array(2), o = {};
a.constructor = o;
o[Symbol.species] = function(n) {
  return target;
};
try {
  a.filter(function(x, i) {
    if (!i) a.buffer.transfer();
    return true;
  });
  false;
} catch (e) {
  e instanceof TypeError && target[0] === 7n && target[1] === 0n;
}
