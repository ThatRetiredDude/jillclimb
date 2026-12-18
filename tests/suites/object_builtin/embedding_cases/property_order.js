let o = {
  get first() {
    Reflect.deleteProperty(this, "deleted");
    Object.defineProperty(this, "hidden", { enumerable: true });
    this.extra = 1;
    return Object.values({
      get nested() {
        return 5;
      },
    })[0];
  },
  deleted: 3,
};
Object.defineProperty(o, "hidden", { value: 7, configurable: true });
let pairs = Object.entries(o);
pairs.length === 2 && pairs[0][0] === "first" && pairs[0][1] === 5
  && pairs[1][0] === "hidden" && pairs[1][1] === 7;
