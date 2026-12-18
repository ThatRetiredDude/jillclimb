try {
  z.until(z.withTimeZone("+00:00"), {
    largestUnit: "day",
    get roundingMode() {
      throw 49;
    },
  });
  false;
} catch (e) {
  e === 49;
}
