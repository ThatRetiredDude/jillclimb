try {
  new Temporal.Instant(0);
} catch (e) {
  thrown = e.name;
}
thrown === "TypeError";
