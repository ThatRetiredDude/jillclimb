let seen = "",
  a = [0, 1, 2],
  len = {
    valueOf() {
      seen += "v";
      return 2;
    },
  };
Object.defineProperties(a, {
  length: { value: len },
  get done() {
    seen += "d";
    return { value: true };
  },
});
seen === "dvv" && a.length === 2 && a.done && !(2 in a);
