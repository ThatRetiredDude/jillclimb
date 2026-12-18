do try {
  throw 1;
} catch (e) {
  if (e) break;
  continue;
} finally {
  2;
} while (false);
