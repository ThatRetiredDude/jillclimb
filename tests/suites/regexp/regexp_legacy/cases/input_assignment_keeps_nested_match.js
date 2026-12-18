let read = 0;
const marker = {};
const v = {
  toString() {
    ++read;
    if (!/(a)/.test("Xab")) throw 1;
    return 42;
  },
};
RegExp.input = v;
if (
  read !== 1 || RegExp.$_ !== "42" || RegExp.$1 !== "a"
  || RegExp.leftContext !== "X" || RegExp.rightContext !== "b"
) throw 2;
let caught = false;
try {
  RegExp.$_ = {
    toString() {
      if (!/b(x)?/.test("abc")) throw 3;
      throw marker;
    },
  };
} catch (e) {
  caught = e === marker;
}
caught && RegExp.input === "abc" && RegExp.$1 === ""
  && RegExp.lastParen === "" && RegExp.lastMatch === "b"
  && RegExp.leftContext === "a" && RegExp.rightContext === "c";
