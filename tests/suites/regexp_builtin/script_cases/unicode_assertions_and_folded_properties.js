const atStart = /(?!^)/uy;
atStart.lastIndex = 1;
const behind = /(?<!^.)/uy;
behind.lastIndex = 2;
const scan = /(?<!^.)/ug;
scan.lastIndex = 1;
const letters = /^[\p{ASCII}--[z]]+$/iv;
atStart.exec("🐛") === null && atStart.lastIndex === 0
  && behind.exec("a🐛") === null && behind.lastIndex === 0
  && scan.exec("a🐛").index === 3 && scan.lastIndex === 3
  && /[\q{a}]/iv.test("A") && !/[^\q{a}]/iv.test("A")
  && /^\p{ASCII}$/iv.test("K")
  && letters.test("KkK") && !letters.test("KZ");
