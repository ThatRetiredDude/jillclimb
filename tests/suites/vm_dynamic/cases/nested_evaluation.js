function f(n) {
  if (n === 0) return 0;
  return eval("f(n-1)") + 1;
}
f(600);
