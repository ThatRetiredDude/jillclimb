function* g() {
  {
    let x = 41;
    yield /x/g.test("x");
    return ++x;
  }
}
var it = g();
it.next().value;
