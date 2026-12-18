let wrapper;
Object.defineProperty(Number.prototype, "localeMatcher", {
  get() {
    wrapper = this;
    this.style = "narrow";
    this.numberingSystem = "THAI";
  },
});
Object.defineProperty(Number.prototype, "numeric", {
  get() {
    if (this !== wrapper) throw 1;
    return "auto";
  },
});
const t = new Intl.RelativeTimeFormat("en-US-u-nu-thai", 7);
const names = Intl.RelativeTimeFormat.supportedLocalesOf([
  "zz",
  "eng-us",
  "en-US",
]);
names.length === 1 && names[0] === "en-US"
  && t.resolvedOptions().locale === "en-US-u-nu-thai"
  && t.format(2, "minutes") === "in ๒m" && t.format(0, "second") === "now";
