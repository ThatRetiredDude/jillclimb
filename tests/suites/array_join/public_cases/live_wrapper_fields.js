let box, seen = "";
Boolean.prototype.length = 4;
Object.defineProperty(Boolean.prototype, "0", {
  get() {
    "use strict";
    box = this;
    this[1] = undefined;
    this[3] = "z";
    return "x";
  },
});
const text = Array.prototype.join.call(true, "/");
const first = box;
Array.prototype.forEach.call(true, function(v, i, receiver) {
  if (receiver !== box || box === first) throw 1;
  if (i === 1 && v !== undefined) throw 2;
  seen += i;
});
text === "x///z" && seen === "013" && Object.hasOwn(first, "1");
