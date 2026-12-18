function* make() {
  yield 21;
  return 21;
}
let g = make();
g.next().value + g.next().value === 42;
