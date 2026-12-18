const NF = Intl.NumberFormat;
const get = Intl.Locale.prototype.getNumberingSystems;
const options = { localeMatcher: "lookup" };
const names = [
  "zh-Hant-TW",
  "sr-Latn",
  "en-IN-x-u-nu-thai",
  "zz-Qaaa-ZZ",
  "ar",
  "ar-SA",
  "hi-IN",
  "ar-SS",
  "AR-ss-1901",
  "ar-SS-u-ca-islamic",
  "ar-SS-x-u-nu-latn",
];
for (const name of names) {
  const expected = NF.supportedLocalesOf(name, options).length
    ? new NF(name, options).resolvedOptions().numberingSystem
    : "latn";
  const list = get.call(new Intl.Locale(name));
  if (list[0] !== expected || new Set(list).size !== list.length) throw name;
}
if (
  get.call(new Intl.Locale("ar")).join() !== "latn,arab"
  || get.call(new Intl.Locale("ar-SA")).join() !== "arab"
  || get.call(new Intl.Locale("hi-IN")).join() !== "latn,deva"
  || get.call(new Intl.Locale("hi-u-nu-latn")).join() !== "latn"
)
  throw "unexpected preferences";
const percent = new NF("ar-SA-u-nu-latn", { style: "percent" });
if (
  percent.formatToParts(0.12).find(part => part.type === "percentSign").value
  !== "٪"
)
  throw "unexpected percent sign";
const regional = new Intl.Locale("ar-SS");
const explicit = new Intl.Locale("ar-SS-u-nu-latn");
const loc = new Intl.Locale("zz-u-nu-arab", { numberingSystem: "unknown" });
Object.defineProperty(loc, "numberingSystem", {
  get() {
    throw 1;
  },
});
Object.defineProperty(Intl, "NumberFormat", {
  get() {
    throw 2;
  },
});
const first = get.call(loc);
first[0] = "changed";
const fresh = get.call(loc);
get.call(regional)[0] = "changed";
fresh.length === 1 && fresh[0] === "unknown" && first !== fresh
  && regional.numberingSystem === undefined && get.call(regional)[0] === "arab"
  && get.call(explicit)[0] === "latn"
  && get.call(new Intl.Locale("zz-Qaaa-ZZ"))[0] === "latn";
