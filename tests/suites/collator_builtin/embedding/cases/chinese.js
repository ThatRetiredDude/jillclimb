const pinyin = Intl.Collator("zh");
const hant = Intl.Collator("zh-Hant-HK");
const tw = Intl.Collator("zh-TW");
const zhuyin = Intl.Collator("zh-u-co-zhuyin");
const search = Intl.Collator("zh-Hant-u-co-pinyin", { usage: "search" });
Intl.Collator.supportedLocalesOf(["zh-Hant", "zh-MO", "zh", "zh-hant"]).join()
    === "zh-Hant,zh-MO,zh"
  && new Intl.Locale("zh-Hant").getCollations().join()
    === "emoji,eor,pinyin,stroke,unihan,zhuyin"
  && hant.resolvedOptions().locale === "zh-Hant"
  && tw.resolvedOptions().locale === "zh-TW"
  && zhuyin.resolvedOptions().collation === "zhuyin"
  && pinyin.compare("吖", "一") < 0 && hant.compare("吖", "一") > 0
  && tw.compare("吖", "一") > 0
  && "吖".localeCompare("一", "zh-HK", { collation: "pinyin" }) < 0
  && hant.compare("一", "八") < 0 && zhuyin.compare("一", "八") > 0
  && pinyin.compare("重", "大") > 0 && pinyin.compare("重庆", "大") < 0
  && pinyin.compare("ā", "á") < 0 && pinyin.compare("ê\u0301", "ế") === 0
  && hant.compare("ㄅ", "a") < 0 && pinyin.compare("ㄅ", "a") > 0
  && pinyin.compare("一", "⼀") < 0
  && "(一)".localeCompare("㈠", "zh", { sensitivity: "base" }) === 0
  && search.resolvedOptions().locale === "zh-Hant"
  && search.compare("中", "a") > 0;
