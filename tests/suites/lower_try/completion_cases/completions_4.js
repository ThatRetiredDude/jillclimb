A: do {
  try {
    throw 1;
  } finally {
    8;
    continue A;
  }
} while (false);
