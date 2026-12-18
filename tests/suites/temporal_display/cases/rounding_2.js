new Temporal.PlainDateTime(1999, 12, 31, 23, 59, 59, 999, 999, 999).toString({
  smallestUnit: "minutes",
  roundingMode: "halfExpand",
}) === "2000-01-01T00:00";
