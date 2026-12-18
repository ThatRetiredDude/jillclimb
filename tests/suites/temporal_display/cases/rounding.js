new Temporal.PlainTime(23, 59, 59, 999, 999, 999).toString({
  fractionalSecondDigits: 3,
  roundingMode: "ceil",
}) === "00:00:00.000";
