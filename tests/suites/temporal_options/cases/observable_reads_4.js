try {
  d.round({
    largestUnit: "typo",
    get relativeTo() {
      throw 45;
    },
  });
  false;
} catch (e) {
  e instanceof RangeError;
}
