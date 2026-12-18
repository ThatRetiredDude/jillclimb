let log = "";
const marker = {};
const target = {
  get length() {
    log += "L";
    return {
      valueOf() {
        log += "N";
        return 3;
      },
    };
  },
  0: {
    toString() {
      log += "S";
      return new Intl.ListFormat(["en"]).resolvedOptions().locale;
    },
  },
};
const list = new Proxy(target, {
  has(t, k) {
    log += "h" + k;
    if (k === "1")
      t[2] = {
        toString() {
          log += "X";
          throw marker;
        },
      };
    return k in t;
  },
  get(t, k) {
    if (k !== "length") log += "g" + k;
    return t[k];
  },
});
const opts = {
  get localeMatcher() {
    log += "M";
    return "lookup";
  },
};
let first = false;
try {
  new Intl.NumberFormat(list, opts);
} catch (e) {
  first = e === marker && log === "LNh0g0Sh1h2g2X";
}
log = "";
let second = false;
try {
  Intl.ListFormat.supportedLocalesOf(list, opts);
} catch (e) {
  second = e === marker && log === "LNh0g0Sh1h2g2X";
}
first && second;
