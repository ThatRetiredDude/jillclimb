let hits = 0;
const groups = {
  get 0() {
    ++hits;
    return "X";
  },
};
const re = {
  flags: "",
  exec() {
    return { 0: "a", groups };
  },
};
RegExp.prototype[Symbol.replace].call(re, "a", "$<0>") === "X" && hits === 1;
