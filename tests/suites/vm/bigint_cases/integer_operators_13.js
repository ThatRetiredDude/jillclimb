try {
  2n + {
    valueOf: function() {
      throw 42n;
    },
  };
} catch (e) {
  e === 42n;
}
