var formatter = new Intl.PluralRules("en", {
  type: "ordinal",
  minimumIntegerDigits: 3,
  minimumFractionDigits: 2,
  maximumFractionDigits: 2,
  roundingIncrement: 25,
  roundingMode: "floor",
});
var holder = { p: formatter, large: 10000000000000000000000000000000023n };
var regional = new Intl.PluralRules("pt-PT-u-nu-arab");
holder.regional = regional;
holder.percent = new Intl.NumberFormat("tr", { style: "percent" });
holder.currency = new Intl.NumberFormat("ar-SS", {
  style: "currency",
  currency: "SSP",
});
holder.bound = holder.currency.format;
holder.years = new Intl.RelativeTimeFormat("ar-u-nu-arab");
holder.duration = new Intl.DurationFormat("ar-SS", { style: "long" });
holder.list = new Intl.ListFormat("tr-TR");
