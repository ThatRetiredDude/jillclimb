try {
  f();
  false;
} catch (e) {
  e instanceof ReferenceError && !("k" in o);
}
