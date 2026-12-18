var P = Intl.PluralRules;
var ru = new P("ru-RU");
var large = 10n ** 520n;
var pt = new P(["qaa", "PT-pt-u-nu-arab", "pt"]);
var arabic = new P("ar");
var ordinal = new P("cy", { type: "ordinal" });
var precise = new P("is", {
  maximumFractionDigits: 60,
  minimumFractionDigits: 60,
});
var compact = new P("fr", { notation: "compact", maximumFractionDigits: 3 });
var alias = new P("iw");
var names = arabic.resolvedOptions().pluralCategories;
ru.resolvedOptions().locale === "ru" && ru.select(large + 21n) === "one"
  && ru.select(large + 24n) === "few" && ru.select(large + 14n) === "many"
  && new P("ru", { minimumFractionDigits: 1 }).select(1) === "other"
  && pt.resolvedOptions().locale === "pt-PT" && pt.select(0) === "other"
  && new P("pt-BR").select(0) === "one" && new P("ja").select(1) === "other"
  && names.join("-") === "zero-one-two-few-many-other"
  && arabic.select(0) === "zero" && arabic.select("99.0001") === "many"
  && ordinal.select(8) === "zero" && alias.resolvedOptions().locale === "he"
  && precise.select("0.1000000000000000000000000000000000021") === "one"
  && compact.select("1100000") === "many"
  && new P("fr").select("1100000") === "other";
