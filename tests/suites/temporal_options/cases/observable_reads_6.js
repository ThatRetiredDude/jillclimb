const i = new Temporal.Instant(0n);
try {
  i.until(i, {
    largestUnit: "day",
    get smallestUnit() {
      throw 47;
    },
  });
  false;
} catch (e) {
  e === 47;
}
