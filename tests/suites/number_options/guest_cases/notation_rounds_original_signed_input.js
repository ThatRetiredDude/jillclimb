function grid(notation, roundingMode, roundingIncrement) {
  const fmt = Intl.NumberFormat("en", {
    notation,
    roundingMode,
    roundingIncrement,
    minimumFractionDigits: 0,
    maximumFractionDigits: 0,
  });
  return (value, expected) =>
    fmt.format(value) === expected
    && fmt.formatToParts(value).map(p => p.value).join("") === expected;
}
const floor = grid("standard", "floor", 1);
const ceil = grid("scientific", "ceil", 1);
const pairs = grid("engineering", "halfExpand", 2);
floor("-2.47e-324", "-0") && floor("-2.48e-324", "-1")
  && ceil("-9.99", "-0E1") && ceil("9.99", "1E1")
  && pairs("999.99", "0E3") && pairs("1000", "2E3");
