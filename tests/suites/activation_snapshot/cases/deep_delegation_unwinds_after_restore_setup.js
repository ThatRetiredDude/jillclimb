const depth = 256;
let unwound = 0;
function* delegate(level) {
  try {
    if (level > 0) yield* delegate(level - 1);
    else yield outer;
  } finally {
    if (level !== unwound) throw "out of order";
    ++unwound;
  }
}
const outer = delegate(depth - 1), alias = outer.next().value;
alias === outer && unwound === 0;
