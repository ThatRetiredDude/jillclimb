function f(n) {
  if (n === 0) return 0;
  try {
    return f(n - 1) + 1;
  } catch (e) {
    return -1;
  }
}
f;
