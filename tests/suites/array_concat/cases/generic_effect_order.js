let order = 0;
const p = {
  get 0() {
    order = order * 10 + 4;
    this[1] = 5;
    return 4;
  },
};
const a = Object.create(p);
Object.defineProperty(p, Symbol.isConcatSpreadable, {
  get: function() {
    if (this !== a) throw 1;
    order = 1;
    return "yes";
  },
});
Object.defineProperty(a, "length", {
  get: function() {
    order = order * 10 + 2;
    return {
      valueOf: function() {
        order = order * 10 + 3;
        return 2.8;
      },
    };
  },
});
const last = {
  get length() {
    throw 99;
  },
};
Object.defineProperty(last, Symbol.isConcatSpreadable, {
  get: function() {
    order = order * 10 + 5;
    return 0;
  },
});
const t = Array.prototype.concat.call(a, last);
order === 12345 && t.length === 3 && t[0] === 4 && t[1] === 5 && t[2] === last;
