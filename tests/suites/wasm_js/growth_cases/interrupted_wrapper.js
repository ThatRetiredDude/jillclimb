const { items } = x;
let attempts = 0, item;
function read() {
  try {
    read();
  } catch (e) {
    if (!(e instanceof RangeError)) throw e;
  }
  if (item === undefined) {
    ++attempts;
    item = items.get(0);
  }
}
read();
if (attempts < 2 || item === null || items.get(0) !== item) throw 1;
let valid = true;
try {
  items.set(0, item);
} catch (e) {
  if (!(e instanceof TypeError)) throw e;
  valid = false;
}
valid;
