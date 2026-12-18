const z = new Temporal.ZonedDateTime(0n, "UTC");
try {
  z.until(z.withCalendar("gregory"), {
    get largestUnit() {
      throw 48;
    },
  });
  false;
} catch (e) {
  e instanceof RangeError;
}
