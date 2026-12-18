const ln = "ln-u-co-phonetic";
const si = "si-u-co-dict";
const phonetic = Intl.Collator(ln, { collation: "dict", sensitivity: "base" });
const dict = Intl.Collator("si-LK", { collation: "DICT" });
const search = Intl.Collator(si, { usage: "search" });
Intl.Collator.supportedLocalesOf(["LN-cd", "si-LK", ln, si, "ln-CD"]).join()
    === "ln-CD,si-LK,ln-u-co-phonetic,si-u-co-dict"
  && new Intl.Locale("ln").getCollations().join() === "emoji,eor,phonetic"
  && new Intl.Locale("si").getCollations().join() === "dict,emoji,eor"
  && phonetic.resolvedOptions().locale === ln
  && phonetic.compare("ngb", "ngz") > 0 && phonetic.compare("NGb", "ngz") < 0
  && phonetic.compare("ngb", "NgB") === 0
  && "ngb".localeCompare("ngz", "ln") < 0
  && "ngb\u0323".localeCompare("ngḅ", ln) === 0
  && "ɔ".localeCompare("o", "ln", { sensitivity: "base" }) === 0
  && "ɔ".localeCompare("o", ln, { usage: "search", sensitivity: "base" }) > 0
  && dict.resolvedOptions().locale === "si"
  && dict.resolvedOptions().collation === "dict"
  && dict.compare("ඥ", "ඣ") < 0 && "ඥ".localeCompare("ඣ", "si") > 0
  && dict.compare("ඥ", "ජ්ඤ") > 0
  && "ඥ".localeCompare("ජ්ඤ", si, { sensitivity: "base" }) === 0
  && dict.compare("අ", "क") < 0 && dict.compare("क", "a") < 0
  && search.resolvedOptions().locale === "si" && search.compare("क", "a") > 0;
