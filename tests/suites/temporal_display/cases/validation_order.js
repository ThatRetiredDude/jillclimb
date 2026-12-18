const i = new Temporal.Instant(0n);
try {
  i.toString({
    smallestUnit: "day",
    get timeZone() {
      throw 42;
    },
  });
  false;
} catch (e) {
  e === 42;
}
