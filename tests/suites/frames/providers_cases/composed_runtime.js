function double(n) {
  return n * 2;
}
function* g() {
  yield double(20);
  return 2;
}
try {
  let it = g();
  it.next().value + it.next().value;
} catch (e) {
  -1;
}
