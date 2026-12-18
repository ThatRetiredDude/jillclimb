var digits = "6".repeat(34);
var value = BigInt(digits);
var opts = {
  style: "percent",
  minimumFractionDigits: 4,
  maximumFractionDigits: 4,
  roundingIncrement: 5000,
  roundingMode: "halfTrunc",
  useGrouping: false,
};
var fmt = Intl.NumberFormat("en", opts), show = fmt.format;
var expected = digits + "00.0000%";
show(value) === expected && value.toLocaleString("en", opts) === expected
  && show(-value) === "-" + expected && show({
    valueOf() {
      return value;
    },
  }) === expected;
