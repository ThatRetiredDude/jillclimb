alias === signed && signed[0] === -9223372036854775807n
  && unsigned[0] === 9223372036854775809n && before === -1n
  && unsigned.at(-1) === 18446744073709551615n
  && bytes.getBigInt64(8, true) === before
  && wide === 27670116110564327425n;
