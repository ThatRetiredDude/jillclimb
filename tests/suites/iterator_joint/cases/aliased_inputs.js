let reads = 0, log = "";
const x = {
  get next() {
    const done = ++reads === 2;
    return () => ({ done });
  },
  return() {
    log += "x";
    throw 1;
  },
};
const y = {
  next() {
    return {};
  },
  return() {
    log += "y";
    return false;
  },
};
const h = Iterator.zip([x, y, x]);
let typed = false;
try {
  h.next();
} catch (e) {
  typed = e instanceof TypeError;
}
reads === 2 && typed && log === "yx" && h.next().done;
