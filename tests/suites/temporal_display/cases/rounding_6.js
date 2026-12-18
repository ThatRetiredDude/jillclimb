new Temporal.PlainTime(2, 3, 4, 5).toString({
  fractionalSecondDigits: 1,
  smallestUnit: "microseconds",
}) === "02:03:04.005000";
