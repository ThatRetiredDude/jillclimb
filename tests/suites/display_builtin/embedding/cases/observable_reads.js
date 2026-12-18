let log = "";
const locales = {
  get length() {
    log += "L";
    return 2;
  },
  get 0() {
    log += "0";
    return "en";
  },
  get 1() {
    log += "1";
    return "fr";
  },
};
const data = {
  get localeMatcher() {
    log += "m";
    return "lookup";
  },
  get style() {
    log += "s";
    return "short";
  },
  get type() {
    log += "t";
    return {
      toString() {
        log += new Intl.DisplayNames("en", { type: "region", style: "short" })
          .of("us");
        return "language";
      },
    };
  },
  get fallback() {
    log += "f";
    return "none";
  },
  get languageDisplay() {
    log += "d";
    return "standard";
  },
};
const names = new Intl.DisplayNames(locales, Object.create(data));
const code = {};
code[Symbol.toPrimitive] = function(hint) {
  log += hint;
  return "en-UK";
};
const label = names.of(code);
const info = names.resolvedOptions();
const keys = Object.keys(info);
info.style = "narrow";
label === "English (UK)" && names.of("qq") === undefined
  && names.resolvedOptions().style === "short"
  && info.locale === "en" && info.type === "language"
  && info.fallback === "none"
  && info.languageDisplay === "standard" && log === "L01mstUSfdstring"
  && keys.length === 5 && keys[0] === "locale" && keys[1] === "style"
  && keys[2] === "type" && keys[3] === "fallback"
  && keys[4] === "languageDisplay";
