var caught;
try {
  explicit.format(time);
} catch (e) {
  caught = e;
}
caught instanceof TypeError && empty.format === bound
  && bound(time) === "01:02:03" && bound(md) === explicit.format(md)
  && explicit.resolvedOptions().month === "2-digit"
  && zone.toLocaleString(locale, { hour: "numeric", minute: "numeric" })
    === "01:30";
