try {
  early.getTimeZoneTransition({});
} catch (e) {
  err = e.name;
}
err === "RangeError";
