delete object.x;
let missing = false;
try {
  b.next(5);
} catch (e) {
  missing = e instanceof ReferenceError;
}
missing && b.next().done && x === 11 && !("x" in object);
