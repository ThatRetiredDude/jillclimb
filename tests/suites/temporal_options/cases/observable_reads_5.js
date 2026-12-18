try {
  d.round({
    roundingIncrement: 0,
    get roundingMode() {
      throw 46;
    },
  });
  false;
} catch (e) {
  e instanceof RangeError;
}
