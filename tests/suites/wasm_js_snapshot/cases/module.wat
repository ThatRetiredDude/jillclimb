(module
  (import "js" "effect" (func $effect (param i32) (result i32)))
  (memory (export "mem") 1)
  (func $start
    (drop
      (call $effect
        (i32.const 0))))
  (start $start)
  (func (export "plus") (result i32)
    (call $effect
      (i32.load8_u
        (i32.const 9)))))
