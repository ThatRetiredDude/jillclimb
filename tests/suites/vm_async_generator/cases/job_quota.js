let it = (async function*() {
  try {
    yield 1;
    yield 2;
  } catch (e) {
    return 3;
  }
})();
try {
  it.next();
} catch (e) {}
