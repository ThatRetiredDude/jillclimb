const standard = Intl.Collator("ko-KR");
const base = Intl.Collator("ko", { sensitivity: "base" });
const search = Intl.Collator("ko-u-co-emoji", { usage: "search" });
Intl.Collator.supportedLocalesOf(["ko-kr", "ko", "KO-KR"]).join() === "ko-KR,ko"
  && standard.resolvedOptions().locale === "ko"
  && search.resolvedOptions().locale === "ko"
  && base.compare("한국", "韓國") === 0 && standard.compare("한국", "韓國") < 0
  && standard.compare("가", "伽") < 0 && standard.compare("伽", "佳") < 0
  && standard.compare("각", "각") === 0
  && "각".localeCompare("角", "ko", { sensitivity: "base" }) === 0
  && standard.compare("힣", "𠀀") < 0 && standard.compare("𠀀", "a") < 0
  && standard.compare("\u11fa", "\u1100\u1102") > 0
  && search.compare("\u11fa", "\u1100\u1102") === 0
  && search.compare("\u1197", "\u1173\u1175\u116e") === 0
  && search.compare("가", "伽") < 0 && search.compare("힣", "a") > 0
  && "가".localeCompare("a", "ko-u-co-emoji") > 0;
