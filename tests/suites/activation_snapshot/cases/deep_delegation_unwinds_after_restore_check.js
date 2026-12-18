let caught;
try {
  alias.throw(outer);
} catch (reason) {
  caught = reason;
}
caught === outer && unwound === depth && outer.next().done;
