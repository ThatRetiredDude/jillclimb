new Temporal.ZonedDateTime(1710053999999999999n, "America/New_York").toString({
  smallestUnit: "second",
  roundingMode: "ceil",
}) === "2024-03-10T03:00:00-04:00[America/New_York]";
