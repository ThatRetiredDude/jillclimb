let seen = 0;
const obj = {
  valueOf: function() {
    seen = seen * 10 + 1;
    this.toString = function() {
      seen = seen * 10 + 2;
      return "7";
    };
    return this;
  },
};
