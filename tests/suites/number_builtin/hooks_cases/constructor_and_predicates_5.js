var a = {
  valueOf: function() {
    return 42n;
  },
};
new Number(a).valueOf() === 42;
