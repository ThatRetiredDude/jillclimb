// Only the finite take has yielded. Keep its remaining count and leave the
// downstream map, filter and unlimited take at their first step.
const prefix = [4, 5, 6, 7].values().take(3);
const first = prefix.next();
const calls = [];
const selected = prefix.map((v, i) => {
    calls.push(v);
    return 10 * v + i;
}).filter((v, i) => i !== 0).take(Infinity);
first.value === 4 && !first.done && calls.length === 0
