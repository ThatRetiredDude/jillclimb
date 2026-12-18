const proto = { points: 40 };
const bump = {
  ["f"]: function(n) {
    return n + 2;
  },
};
let total = 0;
for (let item of [{ __proto__: proto }]) {
  if (/ok/u.test("ok")) total += bump.f(...[item.points]);
}
total;
