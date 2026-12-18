const box = { ref: alias };
Object.defineProperty(alias, "1", {
  get() {
    return box;
  },
  configurable: true,
});
alias[2] = alias;
delete alias.a;
alias.a = 40;
items.length === 3 && items[1] === box && items[2] === alias;
