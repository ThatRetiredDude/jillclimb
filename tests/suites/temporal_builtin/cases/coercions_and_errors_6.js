try {
  new Temporal.Duration(1, -2);
} catch (e) {
  thrown = e.name;
}
thrown === "RangeError";
