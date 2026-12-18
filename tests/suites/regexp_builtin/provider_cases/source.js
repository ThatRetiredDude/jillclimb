var pattern = /ab/g, alias = pattern;
alias.test("abab") && pattern.lastIndex === 2;
