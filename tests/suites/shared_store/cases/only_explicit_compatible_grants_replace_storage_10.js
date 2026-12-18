try {
  b.grow(9);
  false;
} catch (e) {
  e instanceof RangeError;
}
