const reason = {};
const source = {
  toString() {
    throw reason;
  },
};
let count = 0, caught;
function visit(entry) {
  count += 1;
  return decodeURI(entry);
}
try {
  Array.of(source, "next").forEach(visit);
} catch (e) {
  caught = e;
}
caught === reason && count === 1;
