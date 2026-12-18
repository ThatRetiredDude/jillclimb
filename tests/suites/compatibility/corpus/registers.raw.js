// The same register pair has held several names. Mutating the with object
// after suspension must not redirect a write already resolved to the outer bb.
const scope = {aa: 1, longer: 2};
let bb = 40;
function* assign() {
    with (scope) {
        longer += 1;
        aa += 2;
        bb += yield "add";
    }
    return bb;
}

// The old name slot now holds a private argument list. Do not iterate
// the spread input again or confuse the leftover base with the list.
let calls = 0;
const input = [20, 21];
function* collect() {
    calls += 1;
    return Array.of(...input, yield "last");
}
const write = assign(), list = collect();
write.next().value === "add" && list.next().value === "last" && calls === 1
