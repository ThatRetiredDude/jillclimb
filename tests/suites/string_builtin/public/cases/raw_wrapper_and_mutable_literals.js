var seen, checks = 0;
Object.defineProperty(Number.prototype, "length", {
  get: function() {
    "use strict";
    if (typeof this === "object") checks++;
    seen = this;
    this[1] = "before";
    return 2;
  },
});
Object.defineProperty(Number.prototype, "0", {
  get: function() {
    if (this === seen) checks++;
    return "l";
  },
});
var sub = {
  toString: function() {
    seen[1] = "after";
    return "!";
  },
};
var spare = {
  toString: function() {
    throw 1;
  },
};
var result = String.raw({ raw: 12 }, sub, spare);
checks === 2 && result === "l!after";
