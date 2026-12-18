const re = new RegExp("x", "v");
let trace = "", cap = {};
RegExp.prototype.exec = function(s) {
  trace += this.lastIndex;
  if (this.lastIndex === 0) return null;
  this.lastIndex = s.length;
  return {
    get length() {
      trace += "L";
      return 3;
    },
    get 1() {
      trace += "C";
      return cap;
    },
    get 2() {
      throw "too late";
    },
  };
};
const limit = {
  valueOf() {
    trace += "N";
    return 2;
  },
};
const out = re[Symbol.split]("🐛x", limit);
trace === "N02LC" && out.length === 2
  && out[0] === "🐛" && out[1] === cap && re.lastIndex === 0;
