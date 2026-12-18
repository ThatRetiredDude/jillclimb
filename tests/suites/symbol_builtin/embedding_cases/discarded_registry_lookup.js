let trace = "";
const key = {
  [Symbol.toPrimitive](hint) {
    trace += hint;
    return Symbol.iterator;
  },
};
try {
  Symbol.for(key);
} catch (error) {
  if (error instanceof TypeError) trace += "!";
}
trace === "string!";
