function* f() {
  g.next();
  yield 0;
}
var g = f();
