const all = RegExp.prototype[Symbol.matchAll];
let trace = "", pos, initial = 5;
const hit = {
  get 0() {
    trace += "Z";
    return "";
  },
};
const matcher = {
  get lastIndex() {
    trace += "R";
    return pos;
  },
  set lastIndex(n) {
    trace += "S" + n;
    pos = n;
  },
  exec(text) {
    trace += "X";
    return pos < text.length ? hit : null;
  },
};
function create(re, flags) {
  initial = 0;
  trace += flags;
  return matcher;
}
const re = {
  constructor: { [Symbol.species]: create.bind(null) },
  get flags() {
    trace += "F";
    return "gv";
  },
  get lastIndex() {
    trace += "P";
    return initial;
  },
};
const it = all.call(re, "🐛");
const lazy = trace === "FgvPS0";
const first = it.next();
lazy && first.value === hit && !first.done && it.next().done
  && it.next().done && trace === "FgvPS0XZRS2X";
