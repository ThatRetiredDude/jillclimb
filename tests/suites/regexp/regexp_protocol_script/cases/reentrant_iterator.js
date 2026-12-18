let log = "", count = 0, it;
const custom = {
  exec(s) {
    if (s !== "🐛") throw 1;
    count++;
    log += "E";
    if (count > 1) return null;
    return hit;
  },
};
const hit = {
  get 0() {
    log += "W";
    if (!it.next().done) throw 2;
    custom.lastIndex = 0;
    return "";
  },
};
const re = {
  constructor: {},
  get flags() {
    log += "F";
    return "vg";
  },
};
function make(src, flags) {
  if (src !== re || flags !== "vg") throw 3;
  log += "C";
  re.lastIndex = {
    valueOf() {
      log += "L";
      return 4.5;
    },
  };
  return custom;
}
const all = RegExp.prototype[Symbol.matchAll];
re.constructor[Symbol.species] = make.bind(null);
it = all.call(re, "🐛");
const copied = custom.lastIndex === 4;
const first = it.next();
re.constructor[Symbol.species] = () => {};
let caught = false;
try {
  all.call(re, "");
} catch (e) {
  caught = e instanceof TypeError;
}
copied && !first.done && first.value === hit && it.next().done
  && caught && custom.lastIndex === 2 && count === 2 && log === "FCLEWE";
