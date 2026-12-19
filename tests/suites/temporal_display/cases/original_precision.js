const time = new Temporal.PlainTime(0, 0, 0, 1);
[-Number.MIN_VALUE, 4294967296, NaN, Infinity, -Infinity].every(n => {
  try {
    time.toString({
      fractionalSecondDigits: n,
      get roundingMode() {
        throw 1;
      },
      smallestUnit: "second",
    });
    return false;
  } catch (e) {
    return e instanceof RangeError;
  }
}) && time.toString({ fractionalSecondDigits: -0 }) === "00:00:00"
  && time.toString({ fractionalSecondDigits: 9.9999 }) === "00:00:00.001000000";
