new Temporal.Duration(0, 0, 0, 0, 0, 0, 0, -500).toString({
  smallestUnit: "second",
  roundingMode: "halfCeil",
}) === "PT0S";
