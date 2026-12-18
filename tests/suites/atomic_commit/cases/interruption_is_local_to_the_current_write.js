Atomics.store(n, 0, 7);
try {
  Atomics.add(s, 0, true);
} catch (_) {
  1;
}
