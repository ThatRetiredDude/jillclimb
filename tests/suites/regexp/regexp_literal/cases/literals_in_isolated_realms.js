function make(RegExp) {
  return /(?<bug>🐛+)/dugy;
}
const first = make(null);
const second = make(false);
const m = first.exec("🐛🐛!");
first !== second && first.lastIndex === 4 && second.lastIndex === 0
  && m.groups.bug === "🐛🐛" && m.indices.groups.bug === m.indices[1]
  && m.indices[0][1] === 4 && second.test("🐛") && second.lastIndex === 2;
