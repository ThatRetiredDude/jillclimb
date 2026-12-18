const t = { ...null, ...undefined, ..."ab", ...{ 1: 9 } };
t[0] === "a" && t[1] === 9;
