let t = {},
  n = 0,
  p = new Proxy(
    { length: 2 },
    {
      has() {
        throw t;
      },
      get(o, k) {
        n++;
        return o[k];
      },
    },
  );
try {
  Array.prototype.lastIndexOf.call(p, 2);
  false;
} catch (e) {
  e === t && n === 1;
}
