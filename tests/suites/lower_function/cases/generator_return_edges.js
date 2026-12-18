function* f() {
  yield;
  try {
    return 4 + (yield 3);
  } finally {
    yield 2;
  }
}
