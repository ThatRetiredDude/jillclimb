let fmt = Intl.NumberFormat("en", {
  useGrouping: false,
  minimumFractionDigits: 1,
  maximumFractionDigits: 1,
  roundingIncrement: 2,
});
let f = fmt.format, left = 120;
let x = {
  valueOf() {
    return --left ? f(x) : 10n ** 33n + 1n;
  },
};
try {
  f(x) === "1" + "0".repeat(32) + "1.0";
} catch (e) {
  false;
}
