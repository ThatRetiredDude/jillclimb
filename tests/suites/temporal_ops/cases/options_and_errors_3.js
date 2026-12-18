try {
  d.toPlainYearMonth().add("P1D", {
    get overflow() {
      throw 41;
    },
  });
  false;
} catch (e) {
  e === 41;
}
