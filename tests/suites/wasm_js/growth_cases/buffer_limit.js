const a = x.a.buffer, b = x.b.buffer;
try {
  x.grow();
} catch (e) {
  if (!(e instanceof RangeError)) throw e;
}
let rejected = false;
try {
  x.a.buffer;
} catch (e) {
  rejected = e instanceof RangeError;
}
a.detached && b.detached && rejected && x.size() === 2 && x.b.buffer !== b;
