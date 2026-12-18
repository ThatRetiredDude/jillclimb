let caught;
try {
  it.throw(31);
} catch (error) {
  caught = error;
}
caught === 31 && it.next().done && trace === "KGF"
  && !("saved" in receiver) && !("y" in receiver);
