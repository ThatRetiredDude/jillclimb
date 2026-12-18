const n = matchNext("🐛🐛🐛!");
re === alias && re.toString() === "/(?<bug>🐛+)/dguy"
  && m.indices.groups.bug === m.indices[1] && n.groups.bug === "🐛"
  && n.indices[0][0] === 4 && re.lastIndex === 6
  && !re.test("🐛🐛🐛!") && alias.lastIndex === 0;
