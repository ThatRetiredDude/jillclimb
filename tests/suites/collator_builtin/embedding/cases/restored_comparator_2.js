c === aliases.collator && cmp === c.compare && cmp === aliases.compare
  && c.resolvedOptions().locale === "en-u-co-emoji-kf-upper-kn"
  && other.resolvedOptions().locale === "en" && other.compare("ʔ", "") === 0
  && de.resolvedOptions().locale === "de-u-co-phonebk-kf-upper-kn-false"
  && german === de.compare && german("Ä", "AE") > 0
  && search.resolvedOptions().usage === "search" && search.compare === findWord
  && findWord("Müller", "Mueller") === 0 && findWord("Müller", "Muller") !== 0
  && th.resolvedOptions().locale === "th" && th.compare("ฯ", "") === 0
  && es.resolvedOptions().locale === "es-u-co-trad"
  && es.compare("ch", "cz") > 0
  && sv.resolvedOptions().collation === "trad" && sv.compare("w", "v") === 0
  && ja.resolvedOptions().locale === "ja" && japanese === ja.compare
  && japanese("がゝ", "ガヽ") === 0 && japanese("亜", "一") < 0
  && ln.resolvedOptions().locale === "ln-u-co-phonetic-kf-upper-kn-false"
  && ln.compare("kp", "kz") > 0 && ln.compare("KP", "kp") < 0
  && si.resolvedOptions().collation === "dict" && sinhala === si.compare
  && sinhala("ඥ", "ජ්ඤ") === 0 && sinhala("ක", "a") < 0
  && ar.resolvedOptions().locale === "ar-u-co-compat" && arabic === ar.compare
  && arabic("ة", "ت") > 0 && arabic("ب", "a") < 0
  && ko.resolvedOptions().locale === "ko" && korean === ko.compare
  && korean("한국", "韓國") === 0 && korean("가", "a") < 0
  && zh.resolvedOptions().locale === "zh-Hant-u-co-pinyin-kf-upper-kn-false"
  && chinese === zh.compare && chinese("重庆", "大") < 0
  && chinese("吖", "一") < 0
  && tw.resolvedOptions().locale === "zh-TW" && tw.compare("吖", "一") > 0
  && uni.resolvedOptions().locale === "ja-u-co-unihan"
  && byRadical === uni.compare
  && byRadical("𠀀", "中") < 0 && byRadical("㋿", "令和") > 0
  && jl.resolvedOptions().locale === "ko-u-co-searchjl"
  && jl.compare("ᄀᄀᄀ", "깍") === 0
  && da.resolvedOptions().caseFirst === "upper" && da.compare === upper
  && upper("A", "a") < 0
  && fi.resolvedOptions().locale === "fi-u-co-trad"
  && fi.compare("v", "w") === 0
  && cmp("🏳️‍🌈", "🏳‍🌈") === 0
  && cmp("Z", "z") < 0 && cmp("!2", "10") < 0 && cmp("!2", "2") === 0;
