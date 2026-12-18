var order = "";
var tags = {
  length: 3,
  0: "qaa",
  get 1() {
    order += "a";
    return "sh-RS";
  },
  get 2() {
    order += "b";
    return "de";
  },
};
var s = new Intl.Segmenter(tags, {
  get localeMatcher() {
    order += "c";
    return "lookup";
  },
  get granularity() {
    order += "d";
    return "word";
  },
});
var first = s.segment("људи, džak").containing(1);
var full = Intl.Segmenter.supportedLocalesOf([
  "sh-RS-u-ss-standard",
  "qaa",
  "AR",
]);
order === "abcd" && s.resolvedOptions().locale === "sr-Latn"
  && first.segment === "људи" && first.isWordLike
  && full.join() === "sr-Latn-RS-u-ss-standard,ar"
  && new Intl.Segmenter("en-us-u-ss-standard").resolvedOptions().locale
    === "en-US"
  && new Intl.Segmenter("qaa").resolvedOptions().locale === "en";
