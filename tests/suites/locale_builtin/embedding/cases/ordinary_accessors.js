const loc = new Intl.Locale(
  "iw-Hebr-UK-rouse-1901-u-ca-islamicc-co-phonebk-fw-fri-hc-h12-kf-upper-kn-nu-latn",
);
let rejected = false;
try {
  Object.create(loc).language;
} catch (e) {
  rejected = e instanceof TypeError;
}
const tag = loc.baseName;
const valid = loc.language === "he" && loc.script === "Hebr"
  && loc.region === "GB"
  && loc.variants === "1901-rouse" && loc.calendar === "islamic-civil"
  && loc.collation === "phonebk" && loc.firstDayOfWeek === "fri"
  && loc.hourCycle === "h12" && loc.caseFirst === "upper" && loc.numeric
  && loc.numberingSystem === "latn";
Object.defineProperty(loc, "region", {
  get: function() {
    throw 4;
  },
});
valid && rejected && tag === "he-Hebr-GB-1901-rouse"
  && new Intl.Locale(loc).region === "GB";
