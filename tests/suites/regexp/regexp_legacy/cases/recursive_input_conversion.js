let depth = 0;
const input = {
  toString() {
    const n = ++depth;
    if (n < 48) RegExp.$_ = input;
    return n;
  },
};
try {
  RegExp.input = input;
} catch (e) {}
RegExp.input === "1" && depth === 48;
