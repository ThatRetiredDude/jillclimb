let hits = 0;
const groups = {
  get name() {
    hits++;
    return hits;
  },
};
const re = new RegExp("x");
re.exec = function(s) {
  return {
    length: 3,
    0: "too long",
    1: {
      toString() {
        return undefined;
      },
    },
    index: -9,
    groups: groups,
  };
};
const out = "x".replace(re, "$1:$2:$<name>:$<name>:$'");
hits === 2 && out === "undefined::1:2:";
