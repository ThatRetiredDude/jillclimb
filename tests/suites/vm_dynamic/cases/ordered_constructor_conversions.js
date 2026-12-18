let phase = 0;
let first = {
  get toString() {
    phase = 1;
    return function() {
      phase = 2;
      return this;
    };
  },
  valueOf() {
    if (phase !== 2) throw 1;
    phase = 3;
    return "x";
  },
};
let second = {
  [Symbol.toPrimitive](hint) {
    if (phase !== 3 || hint !== "string") throw 2;
    phase = 4;
    return "y";
  },
};
let body = {
  toString() {
    if (phase !== 4) throw 3;
    phase = 5;
    return Function("return 1")() === 1 ? "return x+y" : "";
  },
};
Function(first, second, body)(7, 2) === 9 && phase === 5;
