function* f(n) {
  return n ? 1 + f(n - 1).next().value : 0;
}
f(256).next().value;
