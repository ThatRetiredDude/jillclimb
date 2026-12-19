// Both numeric services canonicalize a resumed locale on the small poll stack.
let reads = 0;
const locales = [{
  toString() {
    reads++;
    return "EN";
  },
}];
const number = new Intl.NumberFormat(locales, {});
const plural = new Intl.PluralRules(locales, {});
// Range conversion resumes exactly once before rendering the first endpoint.
let conversions = 0;
const start = {
  valueOf() {
    conversions++;
    return 1;
  },
};
const parts = number.formatRangeToParts(start, 2);
// Direct option coercion must leave room for guest method lookup too.
const thai = new Intl.NumberFormat("en", {
  numberingSystem: {
    toString() {
      return "thai";
    },
  },
});
thai.resolvedOptions().numberingSystem === "thai"
  && reads === 2 && number.resolvedOptions().locale === "en"
  && plural.resolvedOptions().locale === "en"
  && conversions === 1 && parts[0].value === "1"
  && parts[0].source === "startRange";
