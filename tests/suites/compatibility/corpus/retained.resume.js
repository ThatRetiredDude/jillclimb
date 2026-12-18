// Deleted keys move to the end on reinsertion. Existing cursors must see
// the new entry, not the old one, and never expose a cleared value.
(function() {
  if (
    token.description !== undefined || !weak.has(token) || !weak.has(proxy)
    || weak.has(ticket)
  )
    return "weak identity";
  try {
    proxy.id;
    return "revoked proxy";
  } catch (e) {
    if (!(e instanceof TypeError)) return "proxy error";
  }
  const next = new Ticket();
  owners.set(NaN, next);
  const rest = [...entries];
  if (
    !Object.is(keys.next().value, 0) || owners.get(0) !== ticket
    || rest.length !== 3
    || rest[0][0] !== 1n || rest[0][1] !== proxy || rest[1][0] !== "last"
    || !Number.isNaN(rest[2][0]) || rest[2][1] !== next
    || owners.get(NaN) !== next
    || String(first[1]) !== "T1" || String(next) !== "T2"
  ) return "map position";
  const [key, value] = pending.next().value;
  if (
    key !== token || key !== value || !pending.next().done
    || !exhausted.next().done
  )
    return "cleared set";

  labels.push("extra");
  const names = [];
  for (const char of ["🐈", "Y"]) {
    const [letter, i, [index, label]] = rows.next().value;
    if (letter !== char || i !== names.length + 1 || index !== i)
      return "row cursor";
    names.push(label);
  }
  try {
    rows.next();
    return "strict lengths";
  } catch (e) {
    if (!(e instanceof TypeError)) return "zip error";
  }
  return finished.next().done && rows.next().done
    && list.format(names.sort(order.compare)) === "T2 und T10";
})();
