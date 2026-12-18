let thrown;
try {
  new Temporal.PlainYearMonth(2024, 1, null, n(4));
} catch (e) {
  thrown = e.name;
}
thrown === "TypeError" && order === 123;
