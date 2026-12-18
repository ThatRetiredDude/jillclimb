const locale = new Intl.Locale("en-US");
locale.toString = function() {
  throw 9;
};
const tags = [
  locale,
  {
    toString() {
      return NaN;
    },
  },
  {
    toString() {
      return false;
    },
  },
  "en-US",
];
Intl.getCanonicalLocales(locale)[0] === "en-US"
  && Intl.getCanonicalLocales(tags).join() === "en-US,nan,false";
