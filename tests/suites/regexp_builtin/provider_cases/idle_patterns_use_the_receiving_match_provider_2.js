var caught = false, result;
try {
  result = alias.exec("xabb");
} catch (_) {
  caught = true;
}
!caught && pattern === alias && pattern.lastIndex === 4 && result[1] === "abb"
  && "abxabb".replace(pattern, "[$1]") === "[ab]x[abb]"
  && "xabby".split(pattern).join(":") === "x:abb:y";
