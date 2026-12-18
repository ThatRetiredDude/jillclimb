let log = "";
const locales = {
  length: {
    valueOf() {
      log += "a";
      return 2;
    },
  },
};
Object.defineProperty(locales, "0", {
  get() {
    log += "b";
    locales[1] = {
      toString() {
        log += "c";
        return "eng-US-u-nu-thai";
      },
    };
    return "fr";
  },
});
const opts = Object.create({
  get localeMatcher() {
    log += "d";
    return "lookup";
  },
  get numberingSystem() {
    log += "e";
    return "arab";
  },
  get style() {
    log += "f";
    return {
      toString() {
        log += "g";
        return "short";
      },
    };
  },
  get numeric() {
    log += "h";
    return "auto";
  },
});
const t = new Intl.RelativeTimeFormat(locales, opts);
const amount = {
  valueOf() {
    log += "i";
    return "-1234.5";
  },
};
const unit = {
  toString() {
    log += "j";
    return "quarters";
  },
};
const text = t.format(amount, unit);
const r = t.resolvedOptions();
log === "abcdefghij" && text === "١٬٢٣٤٫٥ qtrs. ago"
  && r.locale === "en-US" && r.numberingSystem === "arab"
  && r.style === "short" && r.numeric === "auto";
