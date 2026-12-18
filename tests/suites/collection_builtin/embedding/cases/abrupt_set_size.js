let set = new Set(), reads = "", size;
let other = {
  size: {
    valueOf() {
      reads += "s";
      return size;
    },
  },
  get has() {
    reads += "h";
    return () => {
      throw "has";
    };
  },
  get keys() {
    reads += "k";
    return () => {
      throw "keys";
    };
  },
};
function rejected(value) {
  size = value;
  try {
    set.isSubsetOf(other);
  } catch (e) {
    return e instanceof TypeError;
  }
  return false;
}
let invalid = rejected(0n) && rejected(Symbol());
size = 0;
invalid && set.isSubsetOf(other) && reads === "ssshk";
