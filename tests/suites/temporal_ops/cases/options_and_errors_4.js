try {
  d.toPlainYearMonth().add("P1W");
  false;
} catch (e) {
  e instanceof RangeError;
}
