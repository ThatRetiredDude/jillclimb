const re = new RegExp("(a)", "ig");
re.lastIndex = 3;
const index = re[Symbol.search]("XaAb");
const restored = re.lastIndex === 3;
const list = re[Symbol.match]("XaAb");
const result = re[Symbol.replace]("XaAb", "$1!");
const parts = re[Symbol.split]("XaAb");
index === 1 && restored && re.lastIndex === 0
  && list[0] === "a" && list[1] === "A"
  && result === "Xa!A!b" && parts.length === 5
  && parts[0] === "X" && parts[1] === "a"
  && parts[2] === "" && parts[3] === "A" && parts[4] === "b";
