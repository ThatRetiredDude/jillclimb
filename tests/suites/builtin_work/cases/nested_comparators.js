function f(n) {
  const a = [2, 1];
  a.sort((x, y) => n > 0 ? (x - y) * f(n - 1) : x - y);
  return a[0];
}
f(120);
