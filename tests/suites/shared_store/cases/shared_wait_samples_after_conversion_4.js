try {
  Atomics.waitAsync(a, 1, -1, NaN);
} catch (e) {
  17;
}
