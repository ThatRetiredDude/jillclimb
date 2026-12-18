function no() {
  throw 17;
}
var a = new Int8Array(0), b = a.toSorted(no), c = new Float16Array([-0]);
a.sort(no) === a && b !== a && b.buffer !== a.buffer && b.length === 0
  && c.sort(no) === c && Object.is(c.toSorted(no)[0], -0);
