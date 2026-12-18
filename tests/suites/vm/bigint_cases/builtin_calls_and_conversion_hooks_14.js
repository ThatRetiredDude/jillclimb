(42n).toString({
  valueOf: function() {
    return undefined;
  },
});
