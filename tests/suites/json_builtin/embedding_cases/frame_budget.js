function next(k, n) {
  if (n > 0) JSON.stringify(n - 1, next);
  return n;
}
let text;
try {
  text = JSON.stringify(600, next);
} catch (e) {
  text = "caught";
}
text === "600";
