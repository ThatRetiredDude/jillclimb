try {
  BigInt({
    valueOf: function() {
      throw 12n;
    },
  });
} catch (e) {
  e === 12n;
}
