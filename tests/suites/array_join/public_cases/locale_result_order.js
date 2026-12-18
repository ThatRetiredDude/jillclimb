let log = "";
const text = {
  toString() {
    log += "s";
    return this;
  },
  valueOf() {
    log += "v";
    return 13;
  },
};
const item = {
  toLocaleString() {
    log += "l";
    return text;
  },
};
const obj = {
  length: 2,
  get 0() {
    log += "a";
    return item;
  },
  get 1() {
    log += "b";
    return null;
  },
};
Array.prototype.toLocaleString.call(obj) === "13," && log === "alsvb";
