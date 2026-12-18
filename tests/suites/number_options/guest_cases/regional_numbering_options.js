const tags = ["qaa", "ar-SS-u-nu-latn", "tr"];
let reads = "";
const options = {
  get localeMatcher() {
    reads += "L";
    return "lookup";
  },
  get numberingSystem() {
    reads += "N";
    return "arab";
  },
};
const nf = new Intl.NumberFormat(tags, options);
const rt = new Intl.RelativeTimeFormat(tags, options);
const df = new Intl.DurationFormat(tags, options);
const pr = new Intl.PluralRules(tags, options);
reads === "LNLNLNL"
  && [nf, rt, df].every(f => {
    const r = f.resolvedOptions();
    return r.locale === "ar-SS" && r.numberingSystem === "arab";
  })
  && nf.format(123n) === "١٢٣"
  && (123n).toLocaleString("ar-SS") === nf.format(123n)
  && (123).toLocaleString("ar-SS-u-nu-latn") === "123"
  && pr.resolvedOptions().locale === "ar" && pr.select(2) === "two";
