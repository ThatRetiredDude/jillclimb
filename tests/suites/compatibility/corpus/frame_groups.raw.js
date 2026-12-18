// Interleave two frames from this script with one from a separate program.
let trail = "";
function* local(label) {
    trail += label;
    return trail += yield label;
}
const first = local("a");
const middle = eval("(function* () { trail += 'b'; return trail += yield 'b'; })")();
const last = local("c");
first.next().value === "a" && middle.next().value === "b" &&
    last.next().value === "c" && trail === "abc"
