const low = 2 ** 160, half = 2 ** 107, high = low + 2 * half;
const tie = BigInt(low) + BigInt(half);
const n = tie + 1n, hex = "0x" + n.toString(16);
0x10000000000000800000000000000000000000001 === high
  && Number(hex) === high && parseInt(hex, 16) === high
  && Number(tie) === low && Number(n) === high
  && tie > low && -tie < -low && n < high && -n > -high
  && Math.sumPrecise([low, half]) === low
  && Math.sumPrecise([low, half, 1]) === high
  && Math.sumPrecise([high, half, -1]) === high;
