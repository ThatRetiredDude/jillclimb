const re = new RegExp("(ab)", "g");
const hit = re.exec("xabab");
hit[0] === "ab" && hit[1] === "ab" && hit.index === 1
  && re.lastIndex === 3 && re.test("xabab") && re.lastIndex === 5
  && !re.test("xabab") && re.lastIndex === 0;
