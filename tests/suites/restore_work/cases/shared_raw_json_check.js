digit.rawJSON === "7" && raw[0] !== raw[1]
  && raw.every(r =>
    JSON.isRawJSON(r) && Object.isFrozen(r) && r.rawJSON === text
  );
