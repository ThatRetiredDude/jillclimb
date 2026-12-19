let trace = "";
function operand(side, value) {
  return {
    [Symbol.toPrimitive](hint) {
      trace += side + hint;
      return value;
    },
  };
}
const left = operand("L", 7n);
const sum = left + operand("R", 4n);
const text = left + operand("R", "4");
const marker = {};
const bad = {
  valueOf() {
    throw marker;
  },
};
let abrupt = false;
try {
  operand("L", Symbol()) + bad;
} catch (error) {
  abrupt = error === marker;
}
sum === 11n && text === "74" && abrupt
  && trace === "LdefaultRdefaultLdefaultRdefaultLdefault";
