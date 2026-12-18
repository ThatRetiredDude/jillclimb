const D = Intl.DisplayNames;
let log = "";
function requests() {
  return {
    length: 5,
    0: "de",
    1: "FRE-ca",
    2: "fr-CA",
    3: "es-419-u-nu-latn",
    get 4() {
      log += "l";
      return {
        toString() {
          log += "t";
          return "ar";
        },
      };
    },
  };
}
const tags = requests();
const options = {
  type: "region",
  get localeMatcher() {
    log += "m";
    tags[1] = "invalid_tag";
    const nested = new D(new Intl.Locale("es-MX"), { type: "region" });
    if (nested.of("FR") !== "Francia") throw "locale";
    return "lookup";
  },
};
const result = D.supportedLocalesOf.call(Intl.NumberFormat, tags, options);
const service = new D(requests(), options);
let rejected = false;
try {
  new D(["ar", "invalid_tag"], options);
} catch (e) {
  rejected = e instanceof RangeError;
}
const fallback = new D("qaa", { type: "script" });
rejected && log === "ltmltm" && result.length === 3 && result[0] === "fr-CA"
  && result[1] === "es-419-u-nu-latn" && result[2] === "ar"
  && service.resolvedOptions().locale === "fr"
  && service.of("gb") === "Royaume-Uni"
  && fallback.resolvedOptions().locale === "en"
  && fallback.of("latn") === "Latin";
