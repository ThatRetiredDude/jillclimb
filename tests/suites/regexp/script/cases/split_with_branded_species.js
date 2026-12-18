const original = /x/u;
const sticky = /(y+|x)/uy;
let trace = "";
original.constructor = {
  [Symbol.species]: function(pattern, flags) {
    if (pattern !== original || flags !== "uy") throw 1;
    trace += "C";
    return sticky;
  },
};
const limit = {
  valueOf() {
    trace += "L";
    sticky.exec = null;
    sticky.lastIndex = 99;
    return 2;
  },
};
const parts = "🐛yyx".split(original, limit);
trace === "CL" && parts.length === 2 && parts[0] === "🐛"
  && parts[1] === "yy" && sticky.lastIndex === 4;
