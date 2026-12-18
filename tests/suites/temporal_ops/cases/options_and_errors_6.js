try {
  new Temporal.Instant(0n).add("P1D");
  false;
} catch (e) {
  e instanceof RangeError;
}
