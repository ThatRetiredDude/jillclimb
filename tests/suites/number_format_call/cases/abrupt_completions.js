var pr = new Intl.PluralRules();
var log = "";
var first = {};
first[Symbol.toPrimitive] = function(hint) {
  log += hint;
  return NaN;
};
var second = {
  valueOf: function() {
    log += "end";
    return 1;
  },
};
var thrown = {
  valueOf: function() {
    throw true;
  },
};
var invalid = {};
Object.defineProperty(invalid, "type", {
  get: function() {
    throw true;
  },
});
