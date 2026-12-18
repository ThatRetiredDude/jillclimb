let n = 0;
async function* g() {
  try {
    yield 1;
  } catch (e) {
    yield e;
  } finally {
    yield 3;
  }
}
let it = g();
it.next();
