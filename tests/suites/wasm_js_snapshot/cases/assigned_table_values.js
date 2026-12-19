// Committed object and integer references keep their identity across restore.
if (
  entries.get(0) !== first || entries.get(1) !== 42 || entries.get(2) !== second
) {
  throw new Error("lost table element");
}
