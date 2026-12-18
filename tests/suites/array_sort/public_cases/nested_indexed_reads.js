function visit(n) {
  const data = [-1, 0];
  const p = new Proxy(data, {
    get(t, k) {
      if (k === "1" && n > 0) return 1 + visit(n - 1);
      return t[k];
    },
  });
  const method = n % 2 === 0 ? Array.prototype.sort : Array.prototype.toSorted;
  const result = method.call(p, (a, b) => b - a);
  return result === p ? data[0] : result[0];
}
visit(40) === 40;
