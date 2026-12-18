const re = new RegExp("x", "g");
function visit(n) {
  return "xx".replace(re, function(w, i, s) {
    if (i === 1) return "b";
    if (n === 0) return "a";
    return visit(n - 1) === "ab" ? "a" : "!";
  });
}
let good = false;
try {
  good = visit(64) === "ab";
} catch (e) {
  good = false;
}
good;
