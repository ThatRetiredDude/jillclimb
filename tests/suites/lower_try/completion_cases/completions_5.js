A: {
  try {
    7;
    break A;
  } finally {
    try {
      8;
      break A;
    } finally {
      9;
    }
  }
}
