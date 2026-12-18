let reads = "";
const tags = ["zz", "PT-pt-u-nu-arab", "en"];
Object.defineProperty(tags, "2", {
  get() {
    reads += "2";
    tags[1] = "de";
    return "ja";
  },
});
const f = new Intl.ListFormat(tags, {
  get localeMatcher() {
    reads += "m";
    return "lookup";
  },
  get type() {
    reads += "t";
    return "unit";
  },
  get style() {
    reads += "s";
    return "narrow";
  },
});
const subset = Intl.ListFormat.supportedLocalesOf.call(null, [
  "zz",
  "DE-de-u-nu-arab",
  "zh-tw",
  "de-DE-u-nu-arab",
  "pt-PT",
]);
let rejected = false;
try {
  new Intl.ListFormat(["ja", "bad_tag"]);
} catch (e) {
  rejected = e instanceof RangeError;
}
rejected && reads === "2mts" && f.resolvedOptions().locale === "pt-PT"
  && f.format("abc") === "a, b e c"
  && subset.join() === "de-DE-u-nu-arab,zh-TW,pt-PT"
  && new Intl.ListFormat("ja-JP").resolvedOptions().locale === "ja"
  && new Intl.ListFormat("zz").resolvedOptions().locale === "en";
