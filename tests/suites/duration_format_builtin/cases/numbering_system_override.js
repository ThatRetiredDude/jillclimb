const f = new Intl.DurationFormat("en-u-nu-latn", { numberingSystem: "tHaI" });
const r = f.resolvedOptions();
const g = new Intl.DurationFormat("en-u-nu-thai", {
  numberingSystem: "foobar",
  microseconds: "numeric",
});
const s = g.resolvedOptions();
r.locale === "en" && r.numberingSystem === "thai"
  && f.format({ seconds: 1 }) === "๑ sec"
  && s.locale === "en-u-nu-thai" && s.numberingSystem === "thai"
  && s.microsecondsDisplay === "auto"
  && g.format({ microseconds: 1 }) === "๐.๐๐๑ ms";
