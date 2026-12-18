const re = /x/g;
const marker = {};
let log = "", fail = false;
const subject = {
  toString() {
    log += "T";
    const inner = re[Symbol.matchAll]({
      toString() {
        log += "N";
        re.lastIndex = 1;
        return "xx";
      },
    });
    if (inner.next().value.index !== 1 || !inner.next().done) throw 1;
    return {};
  },
  valueOf() {
    log += "V";
    if (fail) throw marker;
    re.lastIndex = -0;
    return "xy";
  },
};
Object.defineProperty(re, "exec", {
  get() {
    log += "E";
    return RegExp.prototype.exec;
  },
});
const found = re[Symbol.search](subject);
if (found !== 0 || !Object.is(re.lastIndex, -0)) throw 2;
fail = true;
let caught = false;
try {
  re[Symbol.search](subject);
} catch (e) {
  caught = e === marker;
}
caught && re.lastIndex === 1 && log === "TNVETNV";
