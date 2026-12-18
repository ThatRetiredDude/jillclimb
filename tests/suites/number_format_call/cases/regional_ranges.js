var P = Intl.PluralRules, sl = new P("sl");
var supports = P.supportedLocalesOf([
  "qaa",
  "sh",
  "pt-pt-u-nu-arab",
  "PT-PT-u-nu-arab",
]);
sl.select(1) === "one" && sl.select(101) === "one"
  && sl.selectRange(1, 101) === "few" && sl.selectRange(-1, 1.00001) === "one"
  && new P("de").selectRange(0, 1) === "one"
  && new P("en").selectRange(0, 1) === "other"
  && supports.join(",") === "sr-Latn,pt-PT-u-nu-arab";
