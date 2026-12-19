let result = { 0: "x" }, remaining = 256;
let rx = {
  flags: "g",
  exec() {
    return remaining-- ? result : null;
  },
};
