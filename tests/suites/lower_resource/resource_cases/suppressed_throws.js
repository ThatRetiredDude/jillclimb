let a = {}, b = {};
a[Symbol.dispose] = () => missing;
b[Symbol.dispose] = () => null.x;
SuppressedError = null;
try {
  using x = a, y = b;
  throw 17;
} catch (e) {
  e.error.name === "ReferenceError" && e.suppressed.error.name === "TypeError"
    ? e.suppressed.suppressed
    : 0;
}
