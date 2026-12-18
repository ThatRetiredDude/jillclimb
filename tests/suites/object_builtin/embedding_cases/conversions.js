let log = "",
  k = {
    toString() {
      log += "K";
      return "x";
    },
  };
try {
  Object.hasOwn(null, k);
} catch (e) {
  if (e.name === "TypeError") log += "A";
}
try {
  Object.prototype.hasOwnProperty.call(null, k);
} catch (e) {
  if (e.name === "TypeError") log += "B";
}
log === "AKB";
