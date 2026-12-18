let order = "";
const original = TypeError, marker = {};
TypeError = function() {
  throw marker;
};
const a = {
  [Symbol.toPrimitive](hint) {
    order += "a" + hint;
    return 6n;
  },
};
const b = {
  [Symbol.toPrimitive](hint) {
    order += "b" + hint;
    return "private";
  },
};
const bad = {
  [Symbol.toPrimitive]() {
    throw marker;
  },
};
function rejects(run, text) {
  try {
    run();
    return false;
  } catch (e) {
    const desc = Object.getOwnPropertyDescriptor(e, "message");
    return e instanceof original && desc !== undefined && desc.value === text
      && !desc.enumerable && desc.writable && desc.configurable;
  }
}
let same = false;
try {
  a / bad;
} catch (e) {
  same = e === marker;
}
const nan = "cannot mix BigInt with NaN";
same && a + b === "6private"
  && rejects(() => a - b, nan) && rejects(() => b - a, nan)
  && order === "anumberadefaultbdefaultanumberbnumberbnumberanumber"
  && rejects(() => 4n + undefined, nan)
  && rejects(() => -Infinity * 1n, "cannot mix BigInt with infinity")
  && rejects(() => 3n << "42", "cannot mix BigInt and Number")
  && rejects(() => 0.5 ** 1n, "cannot mix BigInt and Number")
  && 6n == "6" && 6n < 7 && 2n + 3n === 5n;
