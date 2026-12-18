const sym = Symbol.toPrimitive;
const input = {};
let count = 0;
input[sym] = function() {
  ++count;
  throw input;
};
let first = false;
try {
  sym * input;
} catch (e) {
  first = count === 0 && e instanceof TypeError;
}
try {
  sym < input;
} catch (e) {
  first && count === 1 && e === input;
}
