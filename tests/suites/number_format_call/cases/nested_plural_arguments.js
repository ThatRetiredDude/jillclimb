var rules = new Intl.PluralRules("en", { type: "ordinal" });
var left = 120;
var x = {
  valueOf() {
    if (--left === 0) return 10n ** 40n + 1n;
    return rules.select(x) === "one" ? 1 : 0;
  },
};
try {
  rules.select(x) === "one";
} catch (e) {
  false;
}
