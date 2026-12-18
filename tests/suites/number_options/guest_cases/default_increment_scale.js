const N = Intl.NumberFormat;
const decimal = new N("en", { style: "decimal", roundingIncrement: 2 });
const explicit = new N("en", {
  maximumFractionDigits: 0,
  roundingIncrement: 2,
});
const currency = new N("en", {
  style: "currency",
  currency: "USD",
  roundingIncrement: 2,
});
const d = decimal.resolvedOptions(), c = currency.resolvedOptions();
d.minimumFractionDigits === 0 && d.maximumFractionDigits === 0
  && decimal.format("3") === "4" && explicit.format("3") === "4"
  && c.minimumFractionDigits === 2 && c.maximumFractionDigits === 2
  && currency.format("3.01") === "$3.02"
  && currency.format("-3.01") === "-$3.02";
