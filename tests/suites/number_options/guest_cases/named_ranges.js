var mph = new Intl.NumberFormat("ja", {
  style: "unit",
  unit: "mile-per-hour",
  unitDisplay: "long",
});
var length = new Intl.NumberFormat("en", {
  style: "unit",
  unit: "meter",
  unitDisplay: "long",
});
var money = new Intl.NumberFormat("en", {
  style: "currency",
  currency: "USD",
  currencyDisplay: "name",
  maximumFractionDigits: 0,
});
var compact = new Intl.NumberFormat("en", {
  style: "currency",
  currency: "USD",
  notation: "compact",
  maximumFractionDigits: 0,
});
var parts = length.formatRangeToParts(2n, 1);
length.formatRange(2n, 1) === "2–1 meters" && parts[4].source === "shared"
  && parts[4].type === "unit" && parts[4].value === "meters"
  && money.formatRange(2n, 1) === "2–1 US dollars"
  && mph.formatRange(2, 4) === "時速 2～4 マイル"
  && mph.formatRange(2, 2n) === "時速 約2 マイル"
  && compact.formatRange(1000000, 2000000) === "$1M – $2M"
  && compact.formatRange(1, 2000000) === "$1 – $2M";
