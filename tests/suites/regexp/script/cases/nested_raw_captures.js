let log = "";
const raw = {
  toString() {
    log += "!";
    return "converted";
  },
};
const row = [0];
Object.defineProperty(row, 0, {
  get() {
    log += "F";
    return "a:b".split(/:/)[1];
  },
});
const captures = {
  length: 4,
  1: -0,
  get 2() {
    log += "G";
    return "z".replace(/z/, () => [row].flat()[0]);
  },
  3: raw,
};
const rx = /x/;
rx.constructor = {
  [Symbol.species]: function() {
    return {
      exec() {
        this.lastIndex = 1;
        return captures;
      },
    };
  },
};
const out = "x".split(rx, 4);
log === "GF" && out.length === 4 && out[0] === ""
  && Object.is(out[1], -0) && out[2] === "b" && out[3] === raw;
