var log = "";
var locales = {
  length: {
    valueOf: function() {
      log += "a";
      return 3;
    },
  },
};
Object.defineProperty(locales, "0", {
  get: function() {
    log += "b";
    locales[1] = {
      toString: function() {
        log += "c";
        return "eng-gb-u-nu-mathbold";
      },
    };
    return "fr";
  },
});
var opts = {
  minimumFractionDigits: {
    valueOf: function() {
      log += "f";
      return 2;
    },
  },
};
Object.defineProperty(opts, "roundingMode", {
  get: function() {
    log += "d";
    opts.minimumFractionDigits = 8;
    return {
      toString: function() {
        log += "e";
        return "halfEven";
      },
    };
  },
});
var fmt = new Intl.NumberFormat(locales, opts);
var resolved = fmt.resolvedOptions();
log === "abcdef" && resolved.locale === "en-u-nu-mathbold"
  && resolved.minimumFractionDigits === 2 && fmt.format(2) === "𝟐.𝟎𝟎";
