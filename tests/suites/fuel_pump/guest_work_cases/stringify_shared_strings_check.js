const result = JSON.stringify(values);
result.length === 1 + 128 * 262 && reads === 1
  && result.endsWith("💡\\n\"]");
