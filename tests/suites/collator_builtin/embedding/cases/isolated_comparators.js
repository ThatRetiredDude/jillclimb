const a = Intl.Collator(["qfz", "EN-us-u-kn-kf-upper"], { numeric: true });
const b = new Intl.Collator("en-u-kn-kf-upper", {
  numeric: false,
  caseFirst: "lower",
  ignorePunctuation: true,
});
const cmp = a.compare;
const opts = b.resolvedOptions();
Intl.Collator = null;
cmp === a.compare && cmp !== b.compare && cmp.name === "" && cmp.length === 2
  && cmp("A", "a") < 0 && cmp("𝟐", "0002") === 0 && cmp("2", "10") < 0
  && cmp.call(null, "e\u0301", "é") === 0 && cmp() === 0
  && a.resolvedOptions().locale === "en-u-kf-upper-kn"
  && b.compare("2", "10") > 0 && b.compare("a", "A") < 0
  && b.compare("i.t", "it") === 0
  && opts.locale === "en" && opts.collation === "default"
  && opts.numeric === false && opts.caseFirst === "lower"
  && opts.usage === "sort"
  && "é".localeCompare("e", "en", { sensitivity: "base", usage: "search" })
    === 0;
