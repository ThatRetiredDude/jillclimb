let calls = 0;
const filler = {
  toString() {
    ++calls;
    return "💡";
  },
};
