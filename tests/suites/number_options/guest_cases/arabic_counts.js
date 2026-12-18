const r = new Intl.RelativeTimeFormat("ar-SS");
const two = r.formatToParts(2, "year"), few = r.formatToParts(3, "year");
const duration = new Intl.DurationFormat("ar-SS", { style: "long" });
const hour = new Intl.NumberFormat("ar-SS", {
  style: "unit",
  unit: "hour",
  unitDisplay: "long",
});
r.resolvedOptions().numberingSystem === "arab"
  && two.length === 1 && two[0].type === "literal" && two[0].unit === undefined
  && two[0].value === "خلال سنتين"
  && few[1].unit === "year" && few[1].type === "integer" && few[1].value === "٣"
  && hour.format(1) === "١ ساعة" && hour.format(2) === "٢ ساعتان"
  && duration.format({ hours: 3 }) === "٣ ساعات"
  && new Intl.DurationFormat("ar-SS").resolvedOptions().numberingSystem
    === "arab"
  && new Intl.ListFormat("ar").format(["A", "B"]) === "A وB";
