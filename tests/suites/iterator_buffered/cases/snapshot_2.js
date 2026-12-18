try {
  obj.n = 8;
  const a = alias.next().value;
  if (a[0] !== sym || a[1] !== 11n || a[2] !== obj || a[3] !== 2) throw 3;
  const b = w.next().value, c = w.next().value;
  if (b[0] !== 11n || b[1].n !== 8 || c[0] !== obj || c[3] !== 4) throw 4;
  const d = w.next().value, e = w.next().value;
  if (d[0] !== 2 || d[3] !== 5 || e[0] !== 3 || e[3] !== 6 || !w.next().done)
    throw 5;
  if (h.next().value[0] !== obj || h.next().value[1] !== 6 || !h.next().done)
    throw 6;
  if (revoked.next().value[2] !== 4) throw 7;
  let caught = false;
  try {
    revoked.return();
  } catch (err) {
    caught = err instanceof TypeError;
  }
  caught && revoked.next().done && alias === w && partial.return().done
    && idle.next().value[1] === obj && idle.next().done;
} catch (err) {
  false;
}
