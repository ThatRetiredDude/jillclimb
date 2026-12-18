new Temporal.PlainTime(1, 3).round({
  smallestUnit: "minute",
  roundingIncrement: 2.8,
}).minute === 4;
