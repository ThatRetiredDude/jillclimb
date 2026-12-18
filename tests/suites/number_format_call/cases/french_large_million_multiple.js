var fr = new Intl.PluralRules("fr");
var padded = new Intl.PluralRules("fr", { minimumFractionDigits: 1 });
fr.select(1) === "one" && fr.select(1e6) === "many"
  && fr.select(1e18) === "many" && fr.select(-1e18) === "many"
  && fr.select(1e18 - 128) === "other" && fr.select(1e18 + 128) === "other"
  && padded.select(1e18) === "other";
