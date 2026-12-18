let log = "";
const locales = new Proxy(
  { length: 2 },
  {
    has(t, k) {
      log += "?" + k;
      if (k === "0") return false;
      t[k] = "en-u-nu-thai";
      return true;
    },
    get(t, k, r) {
      if (r !== locales) throw 1;
      log += "/" + k;
      return t[k];
    },
  },
);
const opts = Object.create(new Proxy(
  {},
  {
    get(t, k, r) {
      if (r !== opts) throw 2;
      log += "/" + k;
      if (k === "style") {
        t.numeric = "auto";
        return "narrow";
      }
      return t[k];
    },
  },
));
const f = new Intl.RelativeTimeFormat(locales, opts);
log === "/length?0?1/1/localeMatcher/numberingSystem/style/numeric"
  && f.format(-2, "weeks") === "๒w ago" && f.format(-1, "day") === "yesterday";
