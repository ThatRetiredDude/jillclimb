let target = {}, caught = false;
Object.defineProperty(target, "fixed", { value: 1 });
try {
  Object.defineProperties(target, {
    first: { value: 2 },
    fixed: { value: 3 },
    later: { value: 4 },
  });
} catch (e) {
  caught = e.name === "TypeError";
}
caught && target.first === 2 && target.fixed === 1
  && !Object.hasOwn(target, "later");
