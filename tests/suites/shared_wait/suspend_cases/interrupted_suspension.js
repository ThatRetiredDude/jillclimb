try {
  Atomics.wait(a, 0, 0);
} catch (e) {
  1;
}
