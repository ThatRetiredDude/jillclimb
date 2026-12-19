(module
  (import "m" "a" (tag (param i32)))
  (import "m" "b" (tag (param i64)))
  (import "m" "c" (tag (param i32)))
  (import "m" "d" (tag (param i32)))
  (func (param i32)
    i64.const 1
    throw 0))
