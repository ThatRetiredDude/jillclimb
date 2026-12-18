let order = "";
const text = "A\ud83d\ude00Z", marker = {};
const receiver = {
  toString() {
    order += "r";
    return text;
  },
};
const start = {
  valueOf() {
    order += "s";
    return -2.9;
  },
};
const length = {
  valueOf() {
    order += "l";
    return 1.5;
  },
};
const half = String.prototype.substr.call(receiver, start, length);
let caught = false;
try {
  text.substr(Infinity, {
    valueOf() {
      throw marker;
    },
  });
} catch (e) {
  caught = e === marker;
}
caught && order === "rsl" && half === "\ude00"
  && text.substr(-Infinity, Infinity) === text && text.substr(-1) === "Z"
  && text.substr(1, -Infinity) === "" && text.substr(1, NaN) === "";
