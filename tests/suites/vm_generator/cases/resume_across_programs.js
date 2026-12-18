function* f(a) {
  yield () => a;
  a += yield 3;
  return a;
}
var g = f(10), h = g, read = g.next().value;
read();
