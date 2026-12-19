(module
  (import "host" "n" (global $n i32))
  (type $a (array i8))
  (global $a (ref $a)
    (array.new $a
      (i32.add
        (i32.const 261)
        (global.get $n))
      (global.get $n)))
  (func (export "read") (result i32 i32)
    (array.len
      (global.get $a))
    (array.get_u $a
      (global.get $a)
      (i32.const 0))))
