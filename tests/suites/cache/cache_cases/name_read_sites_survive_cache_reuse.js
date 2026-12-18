let key = 8;
class C {
  [key]() {}
  [typeof key]() {}
  [++key]() {}
}
key;
