let order = "";
const tags = new Proxy(
  { length: 3, 0: "en", 2: "en-us" },
  {
    has(t, k) {
      order += "h" + k;
      return k in t;
    },
    get(t, k, r) {
      if (r !== tags) throw 7;
      order += "g" + k;
      return t[k];
    },
  },
);
const options = new Proxy(
  {},
  {
    get(t, k, r) {
      if (r !== options) throw 8;
      order += "o" + k;
      return "lookup";
    },
  },
);
const locales = Intl.ListFormat.supportedLocalesOf(tags, options);
locales.join() === "en,en-US" && order === "glengthh0g0h1h2g2olocaleMatcher";
