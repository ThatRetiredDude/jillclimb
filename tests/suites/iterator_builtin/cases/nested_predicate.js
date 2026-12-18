function f(n) {
  return [n].values().some(v => v === 0 || f(v - 1));
}
f(64);
