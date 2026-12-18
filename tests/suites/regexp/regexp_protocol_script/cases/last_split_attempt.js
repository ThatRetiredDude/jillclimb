const split = RegExp.prototype[Symbol.split];
const pieces = split.call(/^()|()$/v, "ab");
const first = RegExp.input === "ab" && RegExp.lastMatch === ""
  && RegExp.leftContext === "" && RegExp.rightContext === "ab";
const tail = split.call(/$/, "xy");
pieces.length === 1 && pieces[0] === "ab" && first
  && tail.length === 1 && tail[0] === "xy" && RegExp.input === "ab";
