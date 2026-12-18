const all = [
  Intl.Segmenter,
  Intl.DateTimeFormat,
  Intl.NumberFormat,
  Intl.Collator,
  Intl.PluralRules,
  Intl.DisplayNames,
  Intl.DurationFormat,
  Intl.ListFormat,
  Intl.RelativeTimeFormat,
];
let count = 0;
for (const service of all) {
  let reads = 0;
  const items = ["EN-gb-u-nu-arab", "en-GB-u-nu-arab", "zz-ZZ"];
  const opts = {
    get localeMatcher() {
      reads++;
      items[0] = "invalid_tag";
      return {
        toString() {
          reads++;
          return "lookup";
        },
      };
    },
  };
  const subset = service.supportedLocalesOf.call(null, items, opts);
  if (
    reads === 2 && subset.length === 1 && subset[0] === "en-GB-u-nu-arab"
    && service.supportedLocalesOf() !== subset
  ) count++;
}
count === all.length;
