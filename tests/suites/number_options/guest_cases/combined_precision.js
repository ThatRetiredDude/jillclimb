const N = Intl.NumberFormat;
function fmt(roundingPriority, useGrouping) {
  return new N("es", {
    roundingPriority,
    useGrouping,
    roundingMode: "halfEven",
    maximumFractionDigits: 1,
    maximumSignificantDigits: 3,
  });
}
const more = fmt("morePrecision", "auto"),
  less = fmt("lessPrecision", "always");
const m = more.resolvedOptions(), l = less.resolvedOptions();
m.roundingPriority === "morePrecision" && m.useGrouping === "auto"
  && l.roundingPriority === "lessPrecision" && l.useGrouping === "always"
  && more.format("0.25") === "0,25" && less.format("0.25") === "0,2"
  && more.format("1234.55") === "1234,6" && less.format("1234.55") === "1.230"
  && more.format(-1235n) === "-1235" && less.format(-1235n) === "-1.240";
