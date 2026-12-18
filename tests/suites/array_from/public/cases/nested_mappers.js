function f(n) {
  let items = [2, 3];
  let a = Array.from(items, function(x, i) {
    return i === 0 && n > 0 ? f(n - 1) : x;
  });
  return a[0] + a[1];
}
try {
  f(130);
} catch (e) {
  0;
}
