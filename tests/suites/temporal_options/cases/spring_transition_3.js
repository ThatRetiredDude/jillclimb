const day = new Temporal.Duration(0, 0, 0, 1);
day.total("hours") === 24
  && day.total({ unit: "hour", relativeTo: first }) === 23;
