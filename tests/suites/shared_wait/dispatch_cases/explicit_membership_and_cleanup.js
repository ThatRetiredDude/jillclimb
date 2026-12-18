try {
  Atomics.waitAsync(a, 0, 0).async;
} catch (e) {
  false;
}
