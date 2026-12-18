let trace = "";
const key = {};
key[Symbol.toPrimitive] = function(hint) {
  trace += hint;
  return hint === "string" ? "x" : 7;
};
const target = {};
target[Symbol.hasInstance] = function(value) {
  return this === target && value === key && (value in { x: true });
};
(key instanceof target) && key + 1 === 8 && -key === -7
  && trace === "stringdefaultnumber";
