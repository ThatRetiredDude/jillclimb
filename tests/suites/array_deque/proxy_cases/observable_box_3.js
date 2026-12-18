let box, num;
Object.defineProperty(Number.prototype, "length", {
  set(v) {
    box = this;
    num = v;
  },
});
Array.prototype.push.call(7, 2) === 1 && num === 1 && box[0] === 2
  && box.valueOf() === 7;
