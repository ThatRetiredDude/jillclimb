const requested = ["iw", "HE", "eng-us-u-NU-latn", "en"];
const all = Intl.getCanonicalLocales(requested);
const found = Intl.Segmenter.supportedLocalesOf(requested, {
  localeMatcher: "lookup",
});
all.length === 3 && all[0] === "he" && all[1] === "en-US-u-nu-latn"
  && found.length === 2 && found[0] === all[1] && found[1] === "en";
