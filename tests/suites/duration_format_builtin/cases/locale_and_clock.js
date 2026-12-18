const tags = ["zz", "DE-at-u-ca-buddhist-nu-thai", "ja"];
const options = {
  style: "digital",
  minutesDisplay: "auto",
  secondsDisplay: "auto",
  fractionalDigits: 3,
};
const f = new Intl.DurationFormat(tags, options);
const d = Temporal.Duration.from({
  years: -1,
  months: -2,
  hours: -1,
  milliseconds: -125,
});
const text = "-๑ J, ๒ Mon. und ๑:๐๐:๐๐,๑๒๕";
const parts = f.formatToParts(d);
const gaps = parts.filter(p => !("unit" in p));
Intl.DurationFormat.supportedLocalesOf(tags).join()
    === "de-AT-u-ca-buddhist-nu-thai,ja"
  && f.resolvedOptions().locale === "de-u-nu-thai"
  && f.format(d) === text && d.toLocaleString(tags, options) === text
  && parts.map(p => p.value).join("") === text
  && gaps.map(p => p.value).join("|") === ", | und |:|:"
  && new Intl.DurationFormat(tags, { numberingSystem: "latn" })
    .resolvedOptions().locale === "de";
