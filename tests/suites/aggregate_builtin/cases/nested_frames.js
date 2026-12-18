let depth = 60;
function nest() {
  if (depth === 0) return "done";
  depth -= 1;
  const entry = { toString: nest };
  try {
    return AggregateError([entry, entry], entry).message;
  } catch (e) {
    return "caught";
  }
}
nest() === "done" && depth === 0;
