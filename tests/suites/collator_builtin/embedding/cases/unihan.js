const japanese = Intl.Collator("ja-u-co-unihan");
const korean = Intl.Collator("ko", {
  collation: "unihan",
  sensitivity: "base",
});
const zh = Intl.Collator("zh-Hant-u-co-unihan");
new Intl.Locale("ja").getCollations().join() === "emoji,eor,unihan"
  && japanese.resolvedOptions().locale === "ja-u-co-unihan"
  && korean.resolvedOptions().collation === "unihan"
  && zh.resolvedOptions().locale === "zh-Hant-u-co-unihan"
  && japanese.compare("㋿", "令和") > 0 && japanese.compare("あ", "ア") === 0
  && japanese.compare("い", "一") < 0 && japanese.compare("a", "一") < 0
  && korean.compare("韓", "한") > 0 && korean.compare("a", "一") > 0
  && zh.compare("ā", "á") < 0 && zh.compare("a", "一") > 0
  && "𠀀".localeCompare("中", "zh-TW", { collation: "unihan" }) < 0
  && zh.compare("\uFDD0幺", "乡") === 0 && zh.compare("\uFDD0爿", "丬") === 0;
