function loop(n, x) {
  while (n--) {
    x.v = { y: x };
    x.v.z = x.v;
  }
  return x.v.y;
}
function same(a, b) {
  return a === b;
}
function check(n) {
  let x = {};
  return same(...[x], loop(n, x));
}
