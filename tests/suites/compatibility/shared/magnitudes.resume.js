// Reuse the restored signed entries before inserting another magnitude.
magnitude(0) === BigInt(18) && magnitude(1) === BigInt(67)
  && magnitude(2) === BigInt(195)
  && magnitude(-1) === -18n
  && values.slice(3).every((n, i) => n === BigInt(i + 1))
  && magnitude(1) + magnitude(-1) === 49n;
