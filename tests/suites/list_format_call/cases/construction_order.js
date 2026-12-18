let order = "";
const locals = {
  get length() {
    order += "L";
    return 2;
  },
  get 0() {
    order += "0";
    return {
      toString() {
        order += "c";
        return "en";
      },
    };
  },
  get 1() {
    order += "1";
    return "fr";
  },
};
const options = {
  get localeMatcher() {
    order += "m";
    return "lookup";
  },
  get type() {
    order += "t";
    return {
      toString() {
        order += "v";
        return "unit";
      },
    };
  },
  get style() {
    order += "s";
    return "narrow";
  },
};
const target = function() {}.bind(null);
Object.defineProperty(target, "prototype", {
  get() {
    order += "p";
    return 42;
  },
});
const f = Reflect.construct(Intl.ListFormat, [locals, options], target);
order === "pL0c1mtvs" && f.format(["a", "b", "c"]) === "a b c"
  && Object.getPrototypeOf(f) === Intl.ListFormat.prototype;
