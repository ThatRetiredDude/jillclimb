const z = new Temporal.ZonedDateTime(-1n, "US/Eastern");
z.equals(z.withTimeZone("America/New_York"))
  && !z.equals(z.withTimeZone("-05:00"));
