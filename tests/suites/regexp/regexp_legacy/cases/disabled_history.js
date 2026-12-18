class Derived extends RegExp {}
const rx = new Derived("x");
rx.constructor = RegExp;
Object.setPrototypeOf(rx, RegExp.prototype);
if (rx.compile("(y)") !== rx) throw 1;
if (!/(a)/.test("a") || rx.test("z") || RegExp.$1 !== "a") throw 2;
if (rx.exec("y")[1] !== "y") throw 3;
const names = [
  "input",
  "$_",
  "lastMatch",
  "lastParen",
  "leftContext",
  "rightContext",
  "$1",
  "$9",
  "$&",
  "$+",
  "$\x60",
  "$'",
];
let caught = 0;
for (let i = 0; i < names.length; ++i) {
  try {
    RegExp[names[i]];
  } catch (e) {
    if (e instanceof TypeError) ++caught;
  }
}
RegExp.$_ = "replacement";
if (RegExp.input !== "replacement" || caught !== names.length) throw 4;
try {
  RegExp.$1;
} catch (e) {
  if (e instanceof TypeError) ++caught;
}
const ordinary = /12(3)/;
ordinary.constructor = Derived;
ordinary.test(123) && caught === names.length + 1
  && RegExp.input === "123" && RegExp.$1 === "3" && RegExp.$9 === "";
