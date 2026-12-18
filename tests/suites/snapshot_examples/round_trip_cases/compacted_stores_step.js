let ok = pair[0][0] === bytes && pair[1]()[6] === 22;
pair[0][0] = 9;
for (let i = 1; i < 96; i += 2)
  ok = ok && m.get(BigInt(i)) === i
    && cleared.next().value === i && deleted.next().value === i;
m.set(100n, 101);
ok && pair[1]() === 9 && deleted.next().value === 101
  && cleared.next().value === 101 && m.size === 49;
