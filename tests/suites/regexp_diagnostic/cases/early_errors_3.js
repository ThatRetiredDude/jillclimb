/\1/.test("\x01") && /\k<x>/.test("k<x>")
  && /\1(a)/u.test("a") && /\k<same>(?<same>x)/v.test("x");
