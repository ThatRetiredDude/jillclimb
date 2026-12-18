try {
  new Temporal.PlainDateTime(275760, 9, 13, 23, 59, 59, 999).toString({
    fractionalSecondDigits: 0,
    roundingMode: "ceil",
  });
  false;
} catch (e) {
  e instanceof RangeError;
}
