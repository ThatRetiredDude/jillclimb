const D = Intl.DateTimeFormat;
const names = D.supportedLocalesOf([
  "qaa",
  "DE-at",
  "de-AT",
  "ar-EG",
  "ja-JP",
  "zh-u-ca-chinese",
]);
let log = "";
const locales = {
  length: 3,
  0: "qaa",
  1: "DE-at-u-hc-h11-nu-arab",
  get 2() {
    log += "l";
    return "en";
  },
};
const f = D(locales, {
  get hour12() {
    log += "o";
    return false;
  },
  hour: "2-digit",
  minute: "2-digit",
  timeZone: "UTC",
});
const r = f.resolvedOptions();
log === "lo" && names.join() === "de-AT,ar-EG,ja-JP,zh-u-ca-chinese"
  && r.locale === "de-AT-u-nu-arab" && r.hourCycle === "h23"
  && f.format(3600000) === "٠١:٠٠"
  && D("ja", { hour: "numeric", hour12: true }).resolvedOptions().hourCycle
    === "h11"
  && D("fr-u-hc-h24", { timeStyle: "short" }).format(0) === "24:00"
  && D("ar-EG", { calendar: "iso8601" }).format(0) === "١٩٧٠-٠١-٠١";
