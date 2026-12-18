const m = new Map();
const result = JSON.parse("[1,2]", (k, v) => {
  if (k !== "0") return v;
  m.set(k, v);
  return JSON.stringify([m.get(k), 3, 4]);
});
result[0] === "[1,3,4]" && result[1] === 2 && m.get("0") === 1;
