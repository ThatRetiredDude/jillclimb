const z = new Temporal.ZonedDateTime(0n, "UTC");
try {
  z.toString({
    smallestUnit: "hour",
    timeZoneName: {
      toString() {
        throw 45;
      },
    },
  });
  false;
} catch (e) {
  e === 45;
}
