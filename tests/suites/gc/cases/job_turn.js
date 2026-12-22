const token = {};
const resumed = await token;
let order = 0;
const next = Promise.resolve().then(() => {
  if (order !== 1) throw new Error("job ran early");
  return replaceRows(token);
});
if (replaceRows(resumed) !== token) throw new Error("lost await result");
order = 1;
if (await next !== token) throw new Error("lost reaction result");
