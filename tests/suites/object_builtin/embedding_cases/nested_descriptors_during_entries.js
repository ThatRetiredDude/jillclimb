const symbol = Symbol(),
  value = {},
  source = {
    get first() {
      const names = Reflect.ownKeys(this);
      const all = Object.getOwnPropertyDescriptors(this);
      if (
        names.length !== 3 || names[2] !== symbol || all[symbol].value !== value
        || typeof all.first.get !== "function" || all.next.value !== 4
      ) throw 1;
      this.next = value;
      this.extra = 8;
      return all;
    },
    next: 4,
    [symbol]: value,
  };
const entries = Object.entries(source);
entries.length === 2 && entries[0][0] === "first" && entries[1][0] === "next"
  && entries[0][1].next.value === 4 && entries[1][1] === value
  && source.extra === 8;
