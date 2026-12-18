dest = {};
let failed = false;
try {
  g.next(2);
} catch (e) {
  failed = e instanceof TypeError;
}
failed && log === "nr" && !("x" in dest) && g.next().done;
