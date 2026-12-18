let seen = 0;
Promise.resolve().then(() => seen++);
let pending = import(
  {
    toString() {
      seen += 10;
      return "\ud800";
    },
  },
  {
    get with() {
      seen += 100;
      return {};
    },
  }
);
seen;
