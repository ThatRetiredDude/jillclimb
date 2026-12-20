const S = SyntaxError;
const re = /original/g;
re.lastIndex = 2;
[
  ["*secret", "", "invalid atom character"],
  ["x{5,2}", "", "invalid quantifier"],
  ["(", "", "unterminated RegExp group"],
  [")", "", "unmatched closing parenthesis"],
  ["[", "", "unterminated character class"],
  ["[z-a]", "", "character class range is reversed"],
  ["x", "uv", "invalid RegExp flags"],
].every(([source, flags, reason]) =>
  [() => new RegExp(source, flags), () => re.compile(source, flags)].every(create => {
    try {
      create();
    } catch (e) {
      const d = Object.getOwnPropertyDescriptor(e, "message");
      return e instanceof S && d.value === reason && d.configurable && d.writable
        && !d.enumerable;
    }
    return false;
  })
) && re.source === "original" && re.lastIndex === 2;
