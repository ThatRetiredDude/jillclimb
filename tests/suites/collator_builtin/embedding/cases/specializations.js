const tag = "en-u-co-eor";
const emoji = Intl.Collator(tag, { collation: "EMOJI" });
const europe = Intl.Collator(tag, { usage: "sort", collation: "EOR" });
const other = Intl.Collator(tag, { collation: "phonebk" });
const search = Intl.Collator(tag, { usage: "search", collation: "emoji" });
emoji.resolvedOptions().locale === "en"
  && emoji.resolvedOptions().collation === "emoji"
  && emoji.compare("🏳‍🌈", "🏳️‍🌈") === 0 && emoji.compare("😀", "🙂") < 0
  && europe.resolvedOptions().locale === tag && europe.compare("ʔ", "") === 0
  && other.resolvedOptions().locale === tag
  && other.resolvedOptions().collation === "eor"
  && search.resolvedOptions().collation === "default"
  && search.resolvedOptions().locale === "en"
  && search.compare("각", "가ᄀ") === 0 && "ʔ".localeCompare("", tag) === 0;
