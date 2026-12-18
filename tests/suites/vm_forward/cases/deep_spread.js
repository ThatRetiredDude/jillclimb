const a = [];
function f(n) {
  return n ? 1 + f(n - 1, ...a) : 0;
}
f(320);
