const text = "s".repeat(256);
let previous = Object.prototype;
for (let i = 0; i < 128; ++i) {
  const boxed = new String(text);
  Object.setPrototypeOf(boxed, previous);
  previous = boxed;
}
Number.prototype.length = 128 * text.length;
Number.prototype[Number.prototype.length - 1] = "last";
Object.defineProperty(Number.prototype, Number.prototype.length, {
  value: "blocked",
});
Object.setPrototypeOf(Number.prototype, previous);
let failures = 0;
try {
  Array.prototype.shift.call(1);
} catch (e) {
  if (e instanceof TypeError) ++failures;
}
try {
  Array.prototype.unshift.call(1, "x");
} catch (e) {
  if (e instanceof TypeError) ++failures;
}
failures === 2;
