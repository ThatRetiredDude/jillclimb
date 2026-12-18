const sticky = /(x)/y;
const replace = sticky[Symbol.replace];
if (replace.call(sticky, "x", "y") !== "y") throw 1;
sticky.lastIndex = 0;
Object.defineProperty(sticky, "lastIndex", { writable: false });
if (!/(old)/.test("old")) throw 2;
let rejected = 0;
try {
  sticky.test("x");
} catch (e) {
  if (e instanceof TypeError) ++rejected;
}
const kept = RegExp.$1 === "old";
try {
  replace.call(sticky, "x", "y");
} catch (e) {
  if (e instanceof TypeError) ++rejected;
}
const same = RegExp.$1 === "old";
const global = /(x)/g;
global.lastIndex = {
  valueOf() {
    if (/(inner)/.exec("!inner?")[1] !== "inner") throw 3;
    return 0;
  },
};
Object.defineProperty(global, "lastIndex", { writable: false });
try {
  global.exec("x");
} catch (e) {
  if (e instanceof TypeError) ++rejected;
}
kept && same && rejected === 3 && RegExp.$1 === "inner"
  && RegExp.input === "!inner?" && RegExp.leftContext === "!";
