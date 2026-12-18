// The capture index must still distinguish the equal-length names.
const match = lookup("abcdbd");
match.groups.tail === "d" && match.groups.bb === "b"
  && !indexedNames.test("abcddd");
