var order = "";
var options = {};
function watch(name, marker, value) {
  Object.defineProperty(options, name, {
    get: function() {
      order += marker;
      return value;
    },
  });
}
function number(marker, value) {
  return {
    valueOf: function() {
      order += marker;
      return value;
    },
  };
}
watch("localeMatcher", "a", "lookup");
watch("type", "b", {
  toString: function() {
    order += "B";
    return "ordinal";
  },
});
watch("notation", "c", "compact");
watch("compactDisplay", "d", "long");
watch("minimumIntegerDigits", "e", number("E", 3));
watch("minimumFractionDigits", "f", number("F", -1));
watch("maximumFractionDigits", "g", number("G", 900));
watch("minimumSignificantDigits", "h", number("H", 2));
watch("maximumSignificantDigits", "i", number("I", 3));
watch("roundingIncrement", "j", number("J", 1));
watch("roundingMode", "k", "floor");
watch("roundingPriority", "l", "auto");
watch("trailingZeroDisplay", "m", "auto");
watch("numberingSystem", "X", "arab");
watch("style", "Y", "percent");
var pr = new Intl.PluralRules("en-u-nu-arab", options);
var o = pr.resolvedOptions();
order === "abBcdeEfghijJklmHI" && o.locale === "en" && o.type === "ordinal"
  && o.notation === "compact" && o.compactDisplay === "long"
  && o.minimumIntegerDigits === 3 && o.minimumSignificantDigits === 2
  && o.minimumFractionDigits === undefined && o.roundingMode === "floor"
  && pr.select("2") === "two" && pr.select(1234) === "other";
