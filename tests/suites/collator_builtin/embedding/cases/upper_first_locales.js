const da = Intl.Collator("da-DK");
const search = Intl.Collator("da", { usage: "search" });
const mt = Intl.Collator("mt");
const keyword = Intl.Collator("mt-u-kf-upper", { usage: "search" });
const override = Intl.Collator("da-u-kf-lower-kn", {
  usage: "search",
  caseFirst: "upper",
});
const fi = Intl.Collator("fi-u-co-trad", { sensitivity: "base" });
Intl.Collator.supportedLocalesOf(["da", "mt", "fi", "no", "nb", "nn"]).join()
    === "da,mt,fi,no,nb,nn"
  && new Intl.Locale("fi").getCollations().join() === "emoji,eor,trad"
  && da.resolvedOptions().caseFirst === "upper" && da.compare("A", "a") < 0
  && search.resolvedOptions().caseFirst === "false"
  && search.compare("A", "a") > 0
  && da.compare("z", "å") < 0 && search.compare("æ", "ø") < 0
  && "A".localeCompare("a", "da", { caseFirst: "lower" }) > 0
  && mt.compare("A", "a") < 0 && mt.compare("ġ", "g") < 0
  && mt.compare("għ", "h") < 0
  && keyword.resolvedOptions().locale === "mt-u-kf-upper"
  && keyword.compare("A", "a") < 0
  && override.resolvedOptions().locale === "da-u-kn"
  && override.compare("A", "a") < 0
  && fi.resolvedOptions().collation === "trad" && fi.compare("w", "v") === 0
  && "w".localeCompare("v", "fi", { sensitivity: "base" }) > 0
  && ["no", "nb", "nn"].every(tag => Intl.Collator(tag).compare("ø", "å") < 0);
