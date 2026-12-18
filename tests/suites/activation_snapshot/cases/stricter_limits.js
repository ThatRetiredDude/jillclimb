function* g() {
  yield 42;
}
let a = g(), b = g();
b.next();
