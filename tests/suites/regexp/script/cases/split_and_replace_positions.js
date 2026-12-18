const inner = {
  flags: "",
  exec() {
    return { length: 2.5, index: -0, 0: "x", 1: "ok" };
  },
};
RegExp.prototype.exec = function() {
  this.lastIndex = Infinity;
  return {
    length: Infinity,
    get 1() {
      return RegExp.prototype[Symbol.replace].call(inner, "xy", "$1");
    },
    get 2() {
      throw "past limit";
    },
  };
};
const parts = /x/[Symbol.split]("x", 2);
parts.length === 2 && parts[0] === "" && parts[1] === "oky";
