try {
  new Temporal.Instant(8640000000000000000000n).add({ nanoseconds: 1 });
  false;
} catch (e) {
  e instanceof RangeError;
}
