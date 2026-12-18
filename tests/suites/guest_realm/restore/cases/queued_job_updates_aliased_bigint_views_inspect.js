calls === 1 && signed[0] === 1n && unsigned[0] === 1n
  && unsigned.buffer === signed.buffer
  && unsigned instanceof other.BigUint64Array
  && values.get(18446744073709551615n) === unsigned;
