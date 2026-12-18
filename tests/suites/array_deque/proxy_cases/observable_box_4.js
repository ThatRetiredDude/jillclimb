let box, v;
Object.defineProperty(Number.prototype, "length", { value: 3, writable: true });
Object.defineProperty(Number.prototype, "2", {
  get() {
    box = this;
    return 9;
  },
});
Number.prototype[0] = 3;
Number.prototype[1] = 4;
v = Array.prototype.shift.call(5);
v === 3 && box[0] === 4 && box[1] === 9 && box.length === 2;
