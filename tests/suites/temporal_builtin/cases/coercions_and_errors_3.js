try {
  new Temporal.PlainTime({
    valueOf: function() {
      throw 17;
    },
  }, n(5));
} catch (e) {
  thrown = e;
}
thrown === 17 && order === 123;
