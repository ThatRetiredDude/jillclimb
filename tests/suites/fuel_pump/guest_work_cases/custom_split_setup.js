let match = { length: 257 };
let rx = {
  flags: "",
  constructor: {
    [Symbol.species]: function() {
      return {
        exec() {
          this.lastIndex = 1;
          return match;
        },
      };
    },
  },
};
