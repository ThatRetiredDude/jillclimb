const jl = Intl.Collator("ko-u-co-searchjl");
const base = Intl.Collator("ko", {
  collation: "searchjl",
  sensitivity: "base",
  ignorePunctuation: true,
});
const search = Intl.Collator("ko-u-co-searchjl", {
  usage: "search",
  sensitivity: "base",
});
new Intl.Locale("ko").getCollations().join() === "emoji,eor,searchjl,unihan"
  && jl.resolvedOptions().locale === "ko-u-co-searchjl"
  && jl.resolvedOptions().usage === "sort"
  && base.resolvedOptions().collation === "searchjl"
  && search.resolvedOptions().collation === "default"
  && search.compare("각", "강") !== 0
  && jl.compare("ᄀᄀ", "ᄁ") === 0 && jl.compare("ㄲ", "ᄁ") > 0
  && jl.compare("각", "강") < 0
  && base.compare("ᄀᄀᄀ", "ᄀ") === 0 && base.compare("ᄀᄀᄀ", "ᄁᄀ") < 0
  && base.compare("ᄀ-ᄀ", "ᄀ") > 0 && base.compare("깎", "가") === 0
  && "박".localeCompare("봄", "ko-u-co-searchjl", { sensitivity: "base" })
    === 0;
