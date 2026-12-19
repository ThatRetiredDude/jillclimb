try {
  w.m.grow(1n);
  throw 1;
} catch (e) {
  if (!(e instanceof RangeError)) throw e;
}
