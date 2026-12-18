let entered = 0, finished = 0;
const gen = (async function*() {
  try {
    yield 1;
  } finally {
    ++entered;
    for await (const v of [1]) {}
  }
})();
gen.next();
