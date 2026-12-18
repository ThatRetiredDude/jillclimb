var events = "";
var locales = new Proxy(
  { length: 3 },
  {
    has(target, key) {
      events += "h" + key;
      if (key === "1") return false;
      target[key] = key === "0" ? "en-u-nu-mathbold" : "fr";
      return 42;
    },
    get(target, key, receiver) {
      if (receiver !== locales || key === "1") throw 1;
      events += "g" + key;
      return target[key];
    },
  },
);
var options = Object.create(new Proxy(
  {},
  {
    has() {
      throw 2;
    },
    get(target, key, receiver) {
      if (receiver !== options) throw 3;
      if (key === "localeMatcher") events += "m";
      if (key === "style") {
        events += "s";
        return "decimal";
      }
      if (key === "minimumFractionDigits") {
        events += "d";
        return {
          valueOf() {
            events += "v";
            return 2;
          },
        };
      }
      if (key === "roundingMode") {
        events += "r";
        return "floor";
      }
    },
  },
));
Reflect.get = function() {
  throw 4;
};
Reflect.has = function() {
  throw 5;
};
var fmt = Intl.NumberFormat(locales, options);
events === "glengthh0g0h1h2g2msdrv" && fmt.format(2) === "𝟐.𝟎𝟎";
