const max = Number.MAX_VALUE, half = 2 ** 970;
const tie = BigInt(max) + BigInt(half), below = tie - 1n;
const hex = "0x" + below.toString(16);
Number(hex) === max && parseInt(hex, 16) === max
  && Number(below) === max && below > max && -below < -max
  && Number(tie) === Infinity && tie < Infinity
  && Math.sumPrecise([max, half, -1]) === max
  && Math.sumPrecise([max, half]) === Infinity;
