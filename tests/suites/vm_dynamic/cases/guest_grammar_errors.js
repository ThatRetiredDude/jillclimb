let intrinsic = SyntaxError, effect = 0, log = "";
let first, second, third, alias;
SyntaxError = function() {
  throw 33;
};
try {
  eval("effect = 1; var planted; for (async of []) {}");
} catch (e) {
  first = alias = e;
}
try {
  (0, eval)("effect = 2; for (secret?.async of []) {}");
} catch (e) {
  second = e;
}
try {
  Function(
    {
      toString() {
        log += "P";
        return "x";
      },
    },
    {
      toString() {
        log += "B";
        return "effect = 3; ({secret = 1})";
      },
    },
  );
} catch (e) {
  third = e;
}
effect === 0 && !Object.hasOwn(globalThis, "planted") && log === "PB";
