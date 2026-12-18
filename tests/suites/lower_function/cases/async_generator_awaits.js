async function* f(it) {
  yield 1;
  yield* it;
  function n() {
    return 2;
  }
  return 3;
}
