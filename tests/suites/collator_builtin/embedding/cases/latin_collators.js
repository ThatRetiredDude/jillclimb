const tags = ["es-MX", "fr", "it", "sv", "tr", "ES-mx"];
const spanish = Intl.Collator("es-MX-u-co-trad", { collation: "phonebk" });
const swedish = Intl.Collator("sv", { collation: "trad", sensitivity: "base" });
const turkish = Intl.Collator("tr", { usage: "search", sensitivity: "base" });
Intl.Collator.supportedLocalesOf(tags).join() === "es-MX,fr,it,sv,tr"
  && new Intl.Locale("sv").getCollations().join() === "emoji,eor,trad"
  && new Intl.Locale("es").getCollations().join() === "emoji,eor,trad"
  && spanish.resolvedOptions().locale === "es-u-co-trad"
  && spanish.compare("ll", "lz") > 0 && "ll".localeCompare("lz", "es") < 0
  && "LL".localeCompare("LL·", "es-u-co-trad", { sensitivity: "base" }) === 0
  && "ll".localeCompare("ll·", "es-u-co-trad", {
    sensitivity: "accent",
    ignorePunctuation: true,
  }) < 0
  && swedish.resolvedOptions().locale === "sv"
  && swedish.compare("v", "W") === 0
  && swedish.compare("ä", "z") > 0 && "ä".localeCompare("z", "fr") < 0
  && Intl.Collator(["it", "tr"]).resolvedOptions().locale === "it"
  && turkish.compare("I", "ı") === 0 && turkish.compare("i", "İ") === 0
  && turkish.compare("I", "i") < 0;
