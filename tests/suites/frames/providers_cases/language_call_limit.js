function add(n) {
  return n ? 1 + add(n - 1) : 0;
}
try {
  add(8);
} catch (e) {
  e instanceof RangeError && e.message === "call depth limit reached";
}
