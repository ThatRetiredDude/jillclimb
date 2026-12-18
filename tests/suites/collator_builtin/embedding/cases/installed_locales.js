let reads = "";
let list = ["qaa", {
  toString() {
    reads += "D";
    return "deu-u-co-phonebk";
  },
}, "th-TH"];
const tags = Intl.Collator.supportedLocalesOf(list, {
  get localeMatcher() {
    reads += "M";
    return "lookup";
  },
});
const book = Intl.Collator(list, {
  get collation() {
    reads += "C";
    list[1] = "en";
    return "pinyin";
  },
});
const tag = "de-u-co-phonebk";
const same = Intl.Collator(tag, { collation: "PHONEBK" });
const other = Intl.Collator(tag, { collation: "eor" });
const search = Intl.Collator(tag, { usage: "search", sensitivity: "base" });
reads === "DMDC" && tags.join() === "de-u-co-phonebk,th-TH"
  && new Intl.Locale("de-DE").getCollations().join() === "emoji,eor,phonebk"
  && new Intl.Locale("th").getCollations().join() === "emoji,eor"
  && book.resolvedOptions().collation === "phonebk"
  && book.resolvedOptions().locale === tag
  && same.resolvedOptions().locale === tag
  && other.resolvedOptions().locale === "de"
  && other.resolvedOptions().collation === "eor"
  && search.resolvedOptions().locale === "de"
  && search.resolvedOptions().collation === "default"
  && book.compare("Ö", "OE") > 0 && "Ö".localeCompare("OE", "de") < 0
  && search.compare("Müller", "Mueller") === 0
  && Intl.Collator("en", { collation: "phonebk" }).resolvedOptions().collation
    === "default";
