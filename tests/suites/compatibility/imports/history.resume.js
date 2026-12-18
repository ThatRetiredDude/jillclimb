// A second evaluation could throw the same object, so also check the count.
hits === 1 && errors.length === 2 && errors.every(e => e === marker)
  && other.ready && failed !== other && !("ready" in failed)
  && views[0].n === 40 && views[1].n === 2;
