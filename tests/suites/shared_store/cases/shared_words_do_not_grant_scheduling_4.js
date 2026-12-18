try {
  Atomics.waitAsync(wide, 0, 0n, 10);
} catch (e) {
  17;
}
