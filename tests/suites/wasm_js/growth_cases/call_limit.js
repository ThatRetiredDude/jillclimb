function probe(n, direct) {
  if (n) return 1 + probe(n - 1, direct);
  return direct ? x.mem.grow(0) : x.grow();
}
function test(direct) {
  let failures = 0, successes = 0;
  for (let n = 0; n < 36; n++) {
    const old = x.mem.buffer;
    try {
      probe(n, direct);
      if (!old.detached) return false;
      successes++;
    } catch (e) {
      if (!(e instanceof RangeError)) throw e;
      if (old.detached) return false;
      failures++;
    }
    const detached = old.detached;
    x.noop();
    if (detached !== old.detached) return false;
  }
  return failures > 0 && successes > 0;
}
test(true) && test(false);
