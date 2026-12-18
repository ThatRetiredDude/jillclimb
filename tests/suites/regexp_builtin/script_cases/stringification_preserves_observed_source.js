const re = new RegExp("x/y");
BigInt.prototype.toString = function() {
  throw 123;
};
Object.defineProperty(re, "flags", {
  get: function() {
    re.compile("z");
    return {
      toString: function() {
        return 57n;
      },
    };
  },
});
const first = re.toString();
const second = RegExp.prototype.toString.call({ source: 23n, flags: null });
first === "/x\\/y/57" && second === "/23/null" && re.test("z");
