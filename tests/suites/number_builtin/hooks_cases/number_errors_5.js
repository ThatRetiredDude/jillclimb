(42).toFixed({
  valueOf: function() {
    return 1n;
  },
});
