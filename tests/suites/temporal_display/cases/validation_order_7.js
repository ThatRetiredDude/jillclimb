try {
  Temporal.Instant.prototype.toString.call(z, {
    get fractionalSecondDigits() {
      throw 47;
    },
  });
  false;
} catch (e) {
  e instanceof TypeError;
}
