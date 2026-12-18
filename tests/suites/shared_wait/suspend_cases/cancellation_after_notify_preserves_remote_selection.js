try {
  Atomics.notify(b, 0);
} catch (e) {
  false;
}
