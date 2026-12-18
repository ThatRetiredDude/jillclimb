const re = /(a|b)/gu;
const index = {
  valueOf() {
    throw "unexpected index coercion";
  },
};
re.lastIndex = index;
const pos = "🐛ba".search(re);
if (pos !== 2 || re.lastIndex !== index || RegExp.$1 !== "b") throw 1;
const hits = "🐛ba".match(re);
if (
  hits.length !== 2 || hits[0] !== "b" || hits[1] !== "a"
  || !Object.is(re.lastIndex, 0) || RegExp.$1 !== "a"
) throw 2;
re.lastIndex = -0;
if ("z".search(re) !== -1 || !Object.is(re.lastIndex, -0)) throw 3;
if ("z".match(re) !== null || !Object.is(re.lastIndex, 0)) throw 4;
Object.defineProperty(re, "lastIndex", { writable: false });
let refused = false;
try {
  "z".search(re);
} catch (e) {
  refused = e instanceof TypeError;
}
refused && Object.is(re.lastIndex, 0) && RegExp.$1 === "a";
