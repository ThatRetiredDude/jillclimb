const N = Intl.NumberFormat;
const amount = new N("pl-PL", { notation: "compact", compactDisplay: "long" });
const months = new N("pl", {
  style: "unit",
  unit: "month",
  unitDisplay: "long",
});
const money = new N("pl", {
  style: "currency",
  currency: "USD",
  currencyDisplay: "name",
  minimumFractionDigits: 0,
});
const unit = months.formatRangeToParts(1, 22n).find(p => p.type === "unit");
amount.resolvedOptions().locale === "pl"
  && amount.format(2000000n) === "2 miliony"
  && amount.format(12000000) === "12 milionów"
  && amount.format(22000000) === "22 miliony"
  && months.formatRange(1, 22n) === "1–22 miesiące"
  && unit.source === "shared" && unit.value === "miesiące"
  && money.format(2n) === "2 dolary amerykańskie"
  && money.format(12) === "12 dolarów amerykańskich"
  && money.format("2.5") === "2,5 dolara amerykańskiego"
  && new Intl.DurationFormat("pl", { style: "long" }).format({ months: 12 })
    === "12 miesięcy"
  && new Intl.ListFormat("pl").format(["A", "B"]) === "A i B";
