take(good, later);
take(null, later);
count === 2 && rejects(() => take({}, later), TypeError)
  && rejects(() => take(bad, later), TypeError) && count === 2;
