const sort = Intl.Collator("th-TH");
const search = Intl.Collator("th", { usage: "search" });
const unshifted = Intl.Collator("th", { ignorePunctuation: false });
const specialized = Intl.Collator("th-u-co-eor");
sort.resolvedOptions().locale === "th"
  && sort.resolvedOptions().ignorePunctuation
  && sort.compare("กฯๆ", "ก") === 0 && "ก".localeCompare("a", "th") < 0
  && sort.compare("ฺ", "a") < 0 && sort.compare("a", "ໞ") < 0
  && sort.compare("เก", "ข") < 0 && sort.compare("ເໞ", "a") > 0
  && !search.resolvedOptions().ignorePunctuation && search.compare("ก", "a") > 0
  && !unshifted.resolvedOptions().ignorePunctuation
  && unshifted.compare("กฯ", "ก") > 0
  && specialized.resolvedOptions().ignorePunctuation
  && specialized.compare("!a", "a") === 0;
