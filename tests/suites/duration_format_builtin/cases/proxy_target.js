let log = "";
function Other() {}
const proto = {};
const target = new Proxy(Other, {
  get(t, k) {
    log += k;
    return proto;
  },
});
const locales = {
  get length() {
    log += "L";
    return 0;
  },
};
const f = Reflect.construct(Intl.DurationFormat, [locales], target);
log === "prototypeL" && Object.getPrototypeOf(f) === proto
  && Intl.DurationFormat.prototype.format.call(f, "PT1S") === "1 sec";
