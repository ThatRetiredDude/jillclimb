const tag = "en-abcde-"
  + Array.from({ length: 128 }, (_, i) => 10000 + i).join("-");
const bad = tag + "-AbCdE";
function rejects(f) {
  try {
    f(bad);
    return false;
  } catch (e) {
    return e instanceof RangeError;
  }
}
