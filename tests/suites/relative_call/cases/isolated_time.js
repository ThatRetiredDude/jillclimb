const t = new Intl.RelativeTimeFormat("en", { numeric: "auto" });
const r = t.resolvedOptions();
const keys = Object.keys(r).join();
r.style = "narrow";
Intl.PluralRules = null;
Intl.NumberFormat = null;
const parts = t.formatToParts(1234.5, "days");
const y = t.formatToParts(-1, "days");
keys === "locale,style,numeric,numberingSystem"
  && r !== t.resolvedOptions() && r.locale === "en"
  && r.numeric === "auto" && r.numberingSystem === "latn"
  && t.format(-0, "days") === "today"
  && t.format(-1.0001, "quarter") === "1 quarter ago"
  && t.format(1.0005, "hours") === "in 1 hour"
  && parts.length === 7 && parts[0].type === "literal"
  && !Object.hasOwn(parts[0], "unit") && parts[1].unit === "day"
  && parts[2].type === "group" && parts[2].unit === "day"
  && Object.keys(parts[2]).join() === "type,value,unit"
  && y.length === 1 && y[0].type === "literal"
  && !Object.hasOwn(y[0], "unit") && y[0].value === "yesterday";
