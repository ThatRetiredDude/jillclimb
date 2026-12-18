// Strictness comes from the host, not a directive in the retained source.
function capture(n) {
    const args = arguments;
    return () => [this, ++n, args[0]];
}
const read = capture(40);
let unbound;
class Derived extends Object {
    constructor() {
        unbound = () => this;
        return {};
    }
}
new Derived();

// Numbered captures interrupt two overlapping chains of duplicate names.
// Old verifiers charged for every earlier occurrence, including outer ones.
const fields = /(?<x>a)|(b)(?<y>c)|(?:(?<x>d)|(?<y>e)(f)|(?<x>g))|(?<y>h)|(?<x>i)/dg;
const rows = "ab cbcdefghi".matchAll(fields);
rows.next().value.groups.x === "a";
