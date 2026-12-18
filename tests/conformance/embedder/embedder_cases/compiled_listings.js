let a = () => {
    tag: 3 + 6;
  },
  b = function() {
    return "a\\b";
  };
if (
  !$instructions(a).includes("Int8 9") || $instructions(b).includes("Int8 9")
  || !$instructions(b).includes("a\\\\b")
) throw 0;
