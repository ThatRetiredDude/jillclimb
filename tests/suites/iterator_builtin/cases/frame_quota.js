function f(n) {
  return [n].values().some(v => v === 0 || f(v - 1));
}
try {
  f(32);
} catch (e) {
  27;
}
