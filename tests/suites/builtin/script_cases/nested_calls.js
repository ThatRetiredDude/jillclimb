let trace = "";
const key = {
  toString() {
    trace += "s";
    return encodeURIComponent({
      toString() {
        trace += "u";
        return "a b";
      },
    });
  },
};
const array = new Array(Symbol.for("a%20b"), 9);
const offset = {
  valueOf() {
    trace += "i";
    return 0;
  },
};
const position = array.indexOf(Symbol.for(key), offset);
position === 0 && trace === "sui" && Array.isArray(array);
