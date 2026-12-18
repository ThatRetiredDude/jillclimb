function add(a, b) {
  const r = a + b;
  return r;
}
function invoke(n) {
  if (n) {
    let x = add(n, 1);
    return x + n;
  }
}
function capture(a) {
  return () => ++a;
}
function mapped(a) {
  return arguments;
}
const f = capture(11), args = mapped(7);
invoke(6);
