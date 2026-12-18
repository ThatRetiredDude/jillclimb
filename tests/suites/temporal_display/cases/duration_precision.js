const duration = new Temporal.Duration(0, 0, 0, 1, 24);
duration.toString() === "P1DT24H"
  && duration.toString({ fractionalSecondDigits: 9 }) === "P1DT24H0.000000000S"
  && duration.toString({ smallestUnit: "nanoseconds" })
    === "P1DT24H0.000000000S"
  && duration.toString({ fractionalSecondDigits: 8 }) === "P2DT0.00000000S";
