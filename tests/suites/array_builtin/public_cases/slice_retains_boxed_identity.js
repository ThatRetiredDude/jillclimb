Object.defineProperty(Number.prototype, "length", {
  get() {
    "use strict";
    const box = this;
    return {
      valueOf() {
        box[0] = box;
        return 1;
      },
    };
  },
});
const a = Array.prototype.slice.call(7);
a.length === 1 && a[0] === a[0][0] && a[0].valueOf() === 7;
