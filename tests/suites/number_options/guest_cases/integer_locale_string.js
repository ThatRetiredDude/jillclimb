var boxed = Object(9007199254740993n), log = "";
var locales = [{
  toString: function() {
    log += "a";
    return "en";
  },
}];
var opts = {
  get useGrouping() {
    log += "b";
    return false;
  },
};
boxed.valueOf = function() {
  throw 1;
};
BigInt.prototype.toString = function() {
  throw 2;
};
Intl.NumberFormat = function() {
  throw 3;
};
var fake = Object.create(boxed), kind;
try {
  fake.toLocaleString(locales, opts);
} catch (err) {
  kind = err;
}
kind instanceof TypeError && log === ""
  && boxed.toLocaleString(locales, opts) === "9007199254740993"
  && log === "ab" && (-12345n).toLocaleString() === "-12,345";
