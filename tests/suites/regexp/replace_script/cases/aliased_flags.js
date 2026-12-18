const rx = new RegExp("g");
const get = Object.getOwnPropertyDescriptor(RegExp.prototype, "source").get;
Object.defineProperty(rx, "flags", { get: get });
BigInt.prototype.toString = function() {
  throw 200;
};
let count = 0;
rx.exec = function() {
  if (++count % 2 === 0) return null;
  return { 0: 2n, 1: 22n, 2: -1n, length: 3, index: 0, groups: "\uD800X" };
};
const a = rx[Symbol.replace](21n, "$1:$2:$<0>:$<1>:$<length>");
const b = rx[Symbol.replace](21n, (w, c, d, i, s, g) => {
  if (
    w === "2" && c === "22" && d === "-1" && i === 0
    && s === "21" && g === "\uD800X"
  ) return 123n;
  return "wrong";
});
a === "22:-1:\uD800:X:21" && b === "1231" && count === 4;
