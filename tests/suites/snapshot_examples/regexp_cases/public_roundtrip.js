const re = new RegExp("(?<bug>🐛+)", "yudg");
const alias = re;
function matchNext(input) {
  return alias.exec(input);
}
const m = matchNext("🐛🐛!");
re.lastIndex === 4 && m.indices.groups.bug === m.indices[1];
