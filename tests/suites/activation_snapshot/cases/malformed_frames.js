function* g(x) {
  {
    let y = x;
    yield y;
  }
}
let a = g(1n), b = g(7n);
a.next();
a;
