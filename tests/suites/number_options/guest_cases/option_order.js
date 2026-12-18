var log = "";
var opts = {};
function watch(key, marker, value) {
  Object.defineProperty(opts, key, {
    get: function() {
      log += marker;
      return value;
    },
  });
}
function count(marker, n) {
  return {
    valueOf: function() {
      log += marker;
      return n;
    },
  };
}
watch("localeMatcher", "a", "lookup");
watch("numberingSystem", "b", "latn");
watch("style", "c", {
  toString: function() {
    log += "C";
    return "decimal";
  },
});
watch("currency", "d", "EUR");
watch("currencyDisplay", "e", "name");
watch("currencySign", "f", "accounting");
watch("unit", "g", "liter");
watch("unitDisplay", "h", "long");
watch("notation", "i", "standard");
watch("minimumIntegerDigits", "j", count("J", 1));
watch("minimumFractionDigits", "k", count("K", 500));
watch("maximumFractionDigits", "l", count("L", 300));
watch("minimumSignificantDigits", "m", count("M", 2));
watch("maximumSignificantDigits", "n", count("N", 4));
watch("roundingIncrement", "o", count("O", 1));
watch("roundingMode", "p", "ceil");
watch("roundingPriority", "q", "auto");
watch("trailingZeroDisplay", "r", "auto");
watch("compactDisplay", "s", "long");
watch("useGrouping", "t", {
  toString: function() {
    log += "T";
    return "min2";
  },
});
watch("signDisplay", "u", "always");
var fmt = Intl.NumberFormat("en", opts);
log === "abcCdefghijJklmnoOpqrMNstTu" && fmt.format(1234.1) === "+1235"
  && fmt.resolvedOptions().minimumFractionDigits === undefined;
