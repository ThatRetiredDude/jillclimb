let log = "";
const locale = new Intl.Locale("de-DE", {
  get hourCycle() {
    log += "l";
    return "h12";
  },
});
function Target() {}
const C = Target.bind(null);
const prototype = {};
Object.defineProperty(C, "prototype", {
  get: function() {
    if (this === C) log += "b";
    return prototype;
  },
});
const wrapper = Reflect.construct(Boolean, [1], C);
log === "lb" && Reflect.get(locale, "language") === "de"
  && Reflect.get(locale, "hourCycle") === "h12"
  && locale.language === "de" && locale.hourCycle === "h12"
  && Object.getPrototypeOf(wrapper) === prototype
  && Boolean.prototype.valueOf.call(wrapper);
