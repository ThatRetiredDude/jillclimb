const F = Intl.RelativeTimeFormat;
let order = "";
const locales = [
  {
    toString() {
      order += "a";
      return "pt-pt-u-nu-thai-x-test";
    },
  },
  {
    toString() {
      order += "b";
      return "ja";
    },
  },
  "DE-at",
  "JA",
  "zz",
];
const options = {
  get localeMatcher() {
    order += "c";
    return "lookup";
  },
};
const list = F.supportedLocalesOf.call(null, locales, options);
const formatter = new F(locales, options);
const parts = formatter.formatToParts(-1.25, "days");
const override = new F("zh-TW-u-nu-thai", { numberingSystem: "mathbold" });
const unknown = new F("ja-u-nu-thai", { numberingSystem: "foobar" });
order === "abcabc" && list.join() === "pt-PT-u-nu-thai-x-test,ja,de-AT"
  && formatter.resolvedOptions().locale === "pt-PT-u-nu-thai"
  && formatter.format(-1.25, "day") === "há ๑,๒๕ dias"
  && parts.length === 5 && parts[2].type === "decimal"
  && parts[2].value === "," && parts[2].unit === "day"
  && !Object.hasOwn(parts[4], "unit")
  && override.resolvedOptions().locale === "zh-TW"
  && override.format(2, "days") === "𝟐 天後"
  && unknown.resolvedOptions().locale === "ja-u-nu-thai"
  && unknown.format(-2, "days") === "๒ 日前";
