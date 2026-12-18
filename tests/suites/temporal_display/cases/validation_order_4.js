try {
  i.toString({
    smallestUnit: "invalid",
    get timeZone() {
      throw 44;
    },
  });
  false;
} catch (e) {
  e instanceof RangeError;
}
