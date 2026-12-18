let m = new Map();
let buf = new ArrayBuffer(16);
let a = { t: /a+/, n: 9999999999n };
m.set(a, buf);
function* g(x) {
  yield x;
  return x;
}
let first = g(a), second = g(buf);
first.next();
second.next();
Promise.resolve(a).then(function(x) {
  x.n += 1n;
});
