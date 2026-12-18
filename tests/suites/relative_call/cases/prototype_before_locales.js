const F = Intl.RelativeTimeFormat;
const target = F.bind(null);
const wanted = {};
let log = "";
Object.defineProperty(target, "prototype", {
  get() {
    log += "a";
    return wanted;
  },
});
const loc = {
  toString() {
    log += "b";
    return "en";
  },
};
const opts = {
  get style() {
    log += "c";
    return "narrow";
  },
};
const f = Reflect.construct(F, [[loc], opts], target);
const text = F.prototype.format.call(f, -2, "weeks");
log === "abc" && Object.getPrototypeOf(f) === wanted && text === "2w ago";
