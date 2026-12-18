// Swapping one pair for a different pair with the same digest yields
// distinct equal-length views of a single UTF-16 backing store.
const n = 320, pair = "\ua2ff\u4093", marker = "\0\ud800";
const block = pair.repeat(n - 1), text = block + marker + block;
const windowAt = i => text.slice(2 * i, 2 * (i + n));
let first, middle, last;
for (let i = 0; i < n; ++i) {
    last = windowAt(i);
    if (i === 0) first = last;
    if (i === n / 2) middle = last;
}
first !== last && last.length === 2 * n;
