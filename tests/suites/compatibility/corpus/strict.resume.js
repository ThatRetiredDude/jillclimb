// The receiver remains uninitialized, not merely undefined, until super().
(function() {
  try {
    unbound();
    return "derived receiver";
  } catch (error) {
    if (!(error instanceof ReferenceError)) return "receiver error";
  }
  const [receiver, n, original] = read();
  if (receiver !== undefined || n !== 41 || read()[1] !== 42 || original !== 40)
    return "strict arguments";
  const rest = [...rows];
  return rest.map(m => m.groups.x ?? m.groups.y).join("") === "cdeghi"
    && rest[0][2] === "b" && rest[2][6] === "f"
    && rest[5].indices.groups.x === rest[5].indices[9];
})();
