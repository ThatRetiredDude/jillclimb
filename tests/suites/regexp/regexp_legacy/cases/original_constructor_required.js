const input = Object.getOwnPropertyDescriptor(RegExp, "input");
const match = Object.getOwnPropertyDescriptor(RegExp, "lastMatch");
if (
  !input || !match || typeof input.set !== "function"
  || typeof input.get !== "function" || typeof match.get !== "function"
) throw 1;
class Derived extends RegExp {}
const proxy = new Proxy(RegExp, {});
const impostors = [
  null,
  undefined,
  {},
  Derived,
  proxy,
  /z/,
  RegExp.prototype,
  13,
];
let caught = 0, converted = 0;
const value = {
  toString() {
    converted++;
    return "bad";
  },
};
for (let i = 0; i < impostors.length; ++i) {
  const target = impostors[i];
  try {
    input.get.call(target);
  } catch (e) {
    if (e instanceof TypeError) ++caught;
  }
  try {
    match.get.call(target);
  } catch (e) {
    if (e instanceof TypeError) ++caught;
  }
  try {
    input.set.call(target, value);
  } catch (e) {
    if (e instanceof TypeError) ++caught;
  }
}
try {
  Derived.$1;
} catch (e) {
  if (e instanceof TypeError) ++caught;
}
try {
  Derived.$_ = value;
} catch (e) {
  if (e instanceof TypeError) ++caught;
}
RegExp.input === "" && converted === 0 && caught === 3 * impostors.length + 2;
