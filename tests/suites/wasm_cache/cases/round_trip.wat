(module
  (type $box (struct (field i32)))
  (import "env" "echo" (func $echo (param i32) (result i32)))
  (tag (param i32))
  (global i32
    (i32.const 0))
  (memory 1)
  (data
    (i32.const 0) "x")
  (table 1 funcref)
  (elem
    (i32.const 0) $echo)
  (func (export "call") (param i32) (result i32)
    (local $wrapped (ref null $box))
    (local.set $wrapped
      (struct.new $box
        (local.get 0)))
    (if (result i32)
      (local.get 0)
      (then
        (call $echo
          (struct.get $box 0
            (local.get $wrapped))))
      (else
        (i32.load8_u
          (i32.const 0))))))
