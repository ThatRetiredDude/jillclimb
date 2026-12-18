const other = next.withTimeZone("UTC");
first.until(other).hours === 23 && next.until(other).blank;
