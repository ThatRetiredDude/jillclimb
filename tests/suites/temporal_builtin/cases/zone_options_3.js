let err;
try {
  dt.toZonedDateTime(early, { disambiguation: "reject" });
} catch (e) {
  err = e.name;
}
err === "RangeError";
