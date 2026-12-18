const options = { style: "unit", unit: "month", unitDisplay: "long" };
const a = new Intl.NumberFormat("sh", options);
const b = new Intl.NumberFormat("sr-RS", options);
const requests = ["sh", "sr-Latn", "pl-PL", "sr"];
Intl.RelativeTimeFormat.supportedLocalesOf(requests).join()
    === "sr-Latn,pl-PL,sr"
  && a.resolvedOptions().locale === "sr-Latn"
  && b.resolvedOptions().locale === "sr"
  && a.format("1.121") === "1,121 mesec" && a.format("1.124") === "1,124 meseca"
  && a.format("1.114") === "1,114 meseci"
  && b.format("1.124") === "1,124 месеца"
  && new Intl.DurationFormat("sh", { style: "long" }).format({ months: 2 })
    === "2 meseca"
  && new Intl.ListFormat("sr").format(["A", "B"]) === "A и B"
  && new Intl.ListFormat("sh").format(["A", "B"]) === "A i B";
