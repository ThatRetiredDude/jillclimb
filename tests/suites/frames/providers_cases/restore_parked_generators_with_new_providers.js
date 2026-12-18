let obj = { n: 0 };
function* g(x) {
  let digit = yield x;
  x.n = x.n * 10 + digit;
  return x;
}
let a = g(obj), b = g(obj);
a.next().value === obj && b.next().value === obj;
