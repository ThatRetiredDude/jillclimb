let log = "", calls = 0, named = 0;
const groups = {
  get x() {
    log += "x";
    return ++named;
  },
};
const m = {
  get length() {
    log += "L";
    return 2;
  },
  get 0() {
    log += "M";
    return calls === 1 ? "" : "y";
  },
  get index() {
    log += "I";
    return 2;
  },
  get 1() {
    log += "A";
    return {
      toString() {
        log += "T";
        return "a";
      },
    };
  },
  get groups() {
    log += "G";
    return groups;
  },
};
const re = {
  flags: "gv",
  exec() {
    log += "X" + this.lastIndex;
    return ++calls > 2 ? null : m;
  },
};
const out = RegExp.prototype[Symbol.replace].call(re, "🐛y", "$1:$<x>/$<x>");
log === "X0MX2MX2LMIATGxxLMIATGxx" && out === "🐛a:1/2";
