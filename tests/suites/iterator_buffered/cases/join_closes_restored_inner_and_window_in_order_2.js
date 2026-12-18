let caught = false;
try {
  alias.join({
    toString() {
      log += "s";
      return ",";
    },
  });
} catch (e) {
  caught = e === marker;
}
caught && alias === f && first[1] === null && calls === 4 && reads === 2
  && f.next().done && w.next().done && log === "sgnnxio";
