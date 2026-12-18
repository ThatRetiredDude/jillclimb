var obj = {
  length: {
    valueOf: function() {
      return 1000000;
    },
  },
};
try {
  String.raw({ raw: obj });
} catch (e) {
  1;
}
