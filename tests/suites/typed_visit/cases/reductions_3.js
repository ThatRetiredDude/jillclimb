var a = new BigUint64Array([8n, 3n]);
a.reduce(function(x, y) {
  return x - y;
}) === 5n;
