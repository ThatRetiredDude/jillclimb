let captured;
Object.defineProperty(Number.prototype, "length", { value: 2 });
Object.defineProperty(Number.prototype, "0", {
  get() {
    "use strict";
    captured = this;
    this[1] = 7;
    return 4;
  },
});
Array.prototype.indexOf.call(3, 7) === 1
  && typeof captured === "object" && captured.valueOf() === 3;
