let flagsReads = 0, first = true;
const re = {
  global: true,
  unicode: false,
  get flags() {
    flagsReads++;
    return "gv";
  },
  exec() {
    if (!first) return null;
    first = false;
    return { 0: "", index: 0 };
  },
};
const out = RegExp.prototype[Symbol.replace].call(re, "🐛", "x");
flagsReads === 1 && re.lastIndex === 2 && out === "x🐛";
