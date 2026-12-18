Temporal.ZonedDateTime.compare(z, z.withTimeZone("Asia/Tokyo")) === 0
  && Temporal.Instant.compare(z, "1970-01-01T00:00Z") === -1;
