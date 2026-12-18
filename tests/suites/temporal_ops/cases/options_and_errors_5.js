try {
  Temporal.Duration.from("P1M").add("P1D");
  false;
} catch (e) {
  e instanceof RangeError;
}
