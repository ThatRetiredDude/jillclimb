let effects = "";
const target = Object.bind(null);
const proto = Object.create(Intl.Segmenter.prototype);
Object.defineProperty(target, "prototype", {
  get() {
    effects += "P";
    return proto;
  },
});
const locales = {
  get length() {
    effects += "L";
    return 1;
  },
  get 0() {
    effects += "T";
    return {
      toString() {
        effects += "t";
        return "en";
      },
    };
  },
};
const opts = {
  get localeMatcher() {
    effects += "M";
    return "lookup";
  },
  get granularity() {
    return {
      toString() {
        effects += "G";
        return "grapheme";
      },
    };
  },
};
const instance = Reflect.construct(Intl.Segmenter, [locales, opts], target);
const segments = instance.segment({
  toString() {
    effects += "S";
    return "a🌷";
  },
});
const hit = segments.containing({
  valueOf() {
    effects += "I";
    return 2;
  },
});
const reason = {};
let caught;
try {
  segments.containing({
    valueOf() {
      throw reason;
    },
  });
} catch (e) {
  caught = e;
}
effects === "PLTtMGSI" && caught === reason
  && Object.getPrototypeOf(instance) === proto
  && hit.segment === "🌷" && hit.input === "a🌷" && hit.index === 1
  && segments.containing(0).segment === "a";
