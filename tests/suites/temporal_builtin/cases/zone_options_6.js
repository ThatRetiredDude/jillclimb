try {
  early.getTimeZoneTransition(null);
} catch (e) {
  err = e.name;
}
err === "TypeError";
