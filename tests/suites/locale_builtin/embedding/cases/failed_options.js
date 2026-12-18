let reason = {}, seen = 0, caught;
const options = {
  get language() {
    seen += 1;
    return "en";
  },
  get script() {
    throw reason;
  },
  get calendar() {
    seen += 1;
  },
};
try {
  new Intl.Locale("de", options);
} catch (e) {
  caught = e;
}
const loc = new Intl.Locale("zh-TW");
loc.toString = function() {
  throw reason;
};
const copy = new Intl.Locale(loc);
caught === reason && seen === 1 && copy.maximize().toString() === "zh-Hant-TW";
