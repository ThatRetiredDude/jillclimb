function* f(it) {
  try {
    const [[x = yield 3]] = it;
  } finally {
    yield 7;
  }
}
