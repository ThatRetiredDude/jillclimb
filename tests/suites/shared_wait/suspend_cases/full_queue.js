if (Atomics.wait(a, 0, 1) !== "not-equal") throw "mismatch";
try {
  Atomics.wait(a, 0, 0);
  false;
} catch (error) {
  error instanceof RangeError;
}
