const C = RegExp;
const names = [
  "input",
  "$_",
  "lastMatch",
  "$&",
  "lastParen",
  "$+",
  "leftContext",
  "$`",
  "rightContext",
  "$'",
  "$1",
  "$2",
  "$3",
  "$4",
  "$5",
  "$6",
  "$7",
  "$8",
  "$9",
];
const input = Object.getOwnPropertyDescriptor(C, "input");
const alias = Object.getOwnPropertyDescriptor(C, "$_");
for (let i = 0; i < names.length; ++i) {
  const key = names[i];
  const d = Object.getOwnPropertyDescriptor(C, key);
  if (!d || !d.configurable || d.enumerable || "writable" in d || "value" in d)
    throw 1;
  if (
    typeof d.get !== "function" || d.get.length !== 0
    || d.get.name !== "get " + key
  ) throw 2;
  if (i < 2) {
    if (
      typeof d.set !== "function" || d.set.length !== 1
      || d.set.name !== "set " + key
    ) throw 3;
  } else if (d.set !== undefined) { throw 4; }
  if (C[key] !== "" || !(delete C[key])) throw 5;
}
RegExp = null;
const done = input.set.call(C, "\uD834");
done === undefined && input.get.call(C) === "\uD834"
  && alias.get.call(C) === "\uD834" && !("input" in C) && !("$_" in C);
