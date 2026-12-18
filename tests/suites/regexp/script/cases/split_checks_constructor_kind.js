let log = "", calls = 0;
function create(original, flags) {
  if (original === re) log += flags;
  return {
    exec(s) {
      calls++;
      return null;
    },
  };
}
const re = {
  constructor: {},
  get flags() {
    log += "f";
    return "?u?";
  },
};
const split = RegExp.prototype[Symbol.split];
re.constructor[Symbol.species] = create.bind(null);
const out = split.call(re, "a🐛b");
let caught = false;
re.constructor[Symbol.species] = () => {};
try {
  split.call(re, "x", 0);
} catch (e) {
  caught = e instanceof TypeError;
}
log === "f?u?y" && calls === 3 && caught && out.length === 1
  && out[0] === "a🐛b";
