var N = Intl.NumberFormat;
var requested = ["qaa", "deu-DE-u-nu-arab", "en-IN", "de-DE-u-nu-arab", "ja"];
var de = new N(requested, { numberingSystem: "LATN" });
var supported = N.supportedLocalesOf(requested);
var inr = new N("en-in-u-ca-gregory-nu-mathbold");
var parts = inr.formatToParts(1234567n);
var zh = new N("zh-Hant-TW", { notation: "compact" });
var taiwan = new N("zh-tw", { notation: "compact" });
var jp = new N("ja", { maximumFractionDigits: 0 });
var regional = new N("pt-PT-u-nu-deva", { numberingSystem: "latn" });
var unsupported = new N("ko-u-nu-latn", { numberingSystem: "native" });
supported.join(",") === "de-DE-u-nu-arab,en-IN,ja"
  && de.resolvedOptions().locale === "de" && de.format(12345.75) === "12.345,75"
  && (12345.75).toLocaleString("de-CH") === de.format(12345.75)
  && inr.resolvedOptions().locale === "en-IN-u-nu-mathbold"
  && inr.format(1234567n) === "𝟏𝟐,𝟑𝟒,𝟓𝟔𝟕"
  && parts[1].type === "group" && parts[2].value === "𝟑𝟒"
  && (1234567n).toLocaleString("en-IN") === "12,34,567"
  && regional.resolvedOptions().locale === "pt-PT"
  && regional.format(1234.5) === "1234,5"
  && new N("pt-BR").format(1234.5) === "1.234,5"
  && zh.resolvedOptions().locale === "zh-Hant" && zh.format(100000000) === "1億"
  && taiwan.resolvedOptions().locale === "zh-TW"
  && taiwan.format(1000000000000) === "1兆"
  && jp.formatRange(1, 2) === "1～2" && jp.formatRange(1, 1.1) === "約1"
  && unsupported.resolvedOptions().locale === "ko-u-nu-latn";
