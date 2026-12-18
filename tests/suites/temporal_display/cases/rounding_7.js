new Temporal.PlainTime(0, 0, 0, 125).toString({
  fractionalSecondDigits: 2.9,
  roundingMode: "halfEven",
}) === "00:00:00.12";
