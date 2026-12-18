const symbol = Symbol("tag");
let calls = 0;
const key = {
  [Symbol.toPrimitive]() {
    return ++calls === 1 ? symbol : "other";
  },
};
const object = {
  [key]: class {
    static seen = this.name;
    static name = "changed";
  },
};
calls === 1 && object[symbol].seen === "[tag]"
  && object[symbol].name === "changed" && !("other" in object);
