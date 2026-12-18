const tag = "ar-u-co-compat";
const standard = Intl.Collator("ar-EG");
const classic = Intl.Collator(tag);
const search = Intl.Collator(tag, { usage: "search" });
Intl.Collator.supportedLocalesOf(["ar-EG", tag]).join()
    === "ar-EG,ar-u-co-compat"
  && new Intl.Locale("ar").getCollations().join() === "compat,emoji,eor"
  && standard.resolvedOptions().locale === "ar"
  && classic.resolvedOptions().locale === tag
  && search.resolvedOptions().locale === "ar"
  && standard.compare("ة", "ت") < 0 && classic.compare("ة", "ت") > 0
  && standard.compare("ى", "ي") < 0 && classic.compare("ى", "ي") > 0
  && "ة".localeCompare("ت", "ar", { collation: "COMPAT" }) > 0
  && standard.compare("أ", "ا\u0654") === 0 && standard.compare("ة", "ﺔ") === 0
  && "آ".localeCompare("ءا", "ar", { sensitivity: "base" }) === 0
  && standard.compare("آ", "ءا") > 0 && standard.compare("ﷲ", "الله") > 0
  && standard.compare("َب", "بَ") > 0
  && standard.compare("ب", "a") < 0 && classic.compare("ب", "a") < 0
  && search.compare("ب", "a") > 0 && search.compare("ت", "ة") < 0;
