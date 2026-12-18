let x = { n: 8 };
let f = () => x.n++;
let v = f();
function g() {
  throw x.n++;
}
try {
  g();
} catch (e) {
  v += e;
}
v;
