(42).toString({
  valueOf: function() {
    return undefined;
  },
});
