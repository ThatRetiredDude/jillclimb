var F = Intl.RelativeTimeFormat, target = F;
for (let i = 0; i < 96; ++i) target = target.bind(null);
var saved = new F("en"), prototype = Object.getPrototypeOf(saved);
var result, trace = 1, choices = [prototype, null, false];
Object.defineProperty(target, "prototype", {
  get() {
    trace *= 2;
    if (result === false) throw trace;
    return result;
  },
});
var locales = {
  0: "en",
  get length() {
    ++trace;
    return 1;
  },
};
function make(index) {
  result = choices[index];
  try {
    const f = Reflect.construct(F, [locales], target);
    const earlier = saved.format(-0, "days");
    return trace === 3 && Object.getPrototypeOf(f) === prototype
      && saved.resolvedOptions().numeric === "always"
      && earlier === f.format(-0, "day")
      && earlier !== f.format(0, "day");
  } catch (e) {
    return e;
  }
}
