var log = "";
var boxed = new Number(-12.5);
boxed.valueOf = function() {
  throw true;
};
var locales = [{
  toString: function() {
    log += "a";
    return "en-u-nu-mathbold";
  },
}];
var opts = {
  minimumFractionDigits: {
    valueOf: function() {
      log += "c";
      return 3;
    },
  },
};
Object.defineProperty(opts, "trailingZeroDisplay", {
  get: function() {
    log += "b";
    opts.minimumFractionDigits = 1;
    return "auto";
  },
});
Intl.NumberFormat = function() {
  throw true;
};
boxed.toLocaleString(locales, opts) === "-𝟏𝟐.𝟓𝟎𝟎" && log === "abc"
  && Number.prototype.toLocaleString.call(-0) === "-0";
