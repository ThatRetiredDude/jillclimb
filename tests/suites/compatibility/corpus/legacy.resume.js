// An unsuccessful match must leave both pieces of history alone.
!/z/.test("xy") && RegExp.$_ === "override"
  && RegExp.lastMatch === "42" && RegExp.lastParen === "2"
  && captures() === "1:42:3";
