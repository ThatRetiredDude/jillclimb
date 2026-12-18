var card = new Intl.PluralRules("en");
var ordinal = new Intl.PluralRules("en", { type: "ordinal" });
var ceil = new Intl.PluralRules("en", {
  maximumFractionDigits: 0,
  roundingMode: "ceil",
});
var fixed = new Intl.PluralRules("en", { minimumFractionDigits: 2 });
var stripped = new Intl.PluralRules("en", {
  minimumFractionDigits: 2,
  trailingZeroDisplay: "stripIfInteger",
});
var large = 10n ** 520n + 22n;
card.select("1.00000") === "one" && card.select() === "other"
  && card.select(Infinity) === "other" && card.select(-1n) === "one"
  && card.selectRange(-1, 1) === "one"
  && card.selectRange(1, 1.0002) === "one"
  && fixed.select(1) === "other" && stripped.select(1) === "one"
  && ceil.select("-1.999") === "one" && ceil.select("1.001") === "other"
  && ordinal.select("9007199254740993") === "few"
  && ordinal.select(large) === "two" && ordinal.select(large - 10n) === "other"
  && ordinal.selectRange(large, -large) === "two"
  && ordinal.selectRange(large, 2) === "other";
