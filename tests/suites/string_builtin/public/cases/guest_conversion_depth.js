var depth = 0, object = {};
object.toString = function() {
  depth++;
  if (depth < 1536) return String(object);
  return "done";
};
var value;
try {
  value = String(object);
} catch (e) {
  value = "caught";
}
value === "done" && depth === 1536;
