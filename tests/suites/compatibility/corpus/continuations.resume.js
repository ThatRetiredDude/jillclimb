// Completing the inner finally must deliver the old return, not the new input.
const end = chain.next(99);
empty(gate.resolve, gate.reject);
for (const f of [empty, used]) {
  try {
    f(gate.resolve, gate.reject);
  } catch (e) {
    if (e instanceof TypeError) failures++;
  }
}
let item;
pending.next().then(r => {
  item = r;
});
gate.resolve(42);
globalThis.check = () =>
  !item.done && item.value === token && entered === 1 && original === token;
end.done && end.value === token && chain.next().done && order === "abc"
  && boxes === 4 && units.length === 2 && units.join("") === "🚀"
  && failures === 4 && caught === token && !original && entered === 1;
