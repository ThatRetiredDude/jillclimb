try {
  new Temporal.PlainDate(1900, 2, 29);
} catch (e) {
  thrown = e.name;
}
thrown === "RangeError";
