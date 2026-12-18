function f(n) {
  if (n === 0) return 0;
  return 1 + f.apply(null, [n - 1]);
}
f(512);
