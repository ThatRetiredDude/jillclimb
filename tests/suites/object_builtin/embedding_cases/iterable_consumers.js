let trace = "",
  key = {
    toString() {
      trace += "k";
      return "__proto__";
    },
  };
let entry = {
  get 0() {
    trace += "0";
    return key;
  },
  get 1() {
    trace += "1";
    return 9;
  },
};
let obj = Object.fromEntries([["__proto__", 1], entry]);
trace === "01k" && Object.getPrototypeOf(obj) === Object.prototype
  && obj.__proto__ === 9;
