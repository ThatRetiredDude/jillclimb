function fraction() {
  return "1.5";
}
const a = { valueOf: fraction };
const b = {};
b[Symbol.toPrimitive] = fraction;
!(0n < a) && !(0n < b) && !(b > 0n) && !(a >= 0n) && !(0n <= b);
