var a = new BigInt64Array([1n, 2n, 3n]);
a.findLast(function(x) {
  return x < 3n;
}) === 2n;
