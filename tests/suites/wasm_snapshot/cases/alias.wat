(module
  (import "a" "effect" (func $effect (param i32) (result i32)))
  (import "a" "tag" (tag $err (param i32)))
  (import "a" "mem" (memory 2 2))
  (import "a" "tab" (table 2 2 funcref))
  (import "a" "g" (global $g (mut i32)))
  (export "effect" (func $effect))
  (export "tag" (tag $err))
  (func (export "read") (result i32 i32 i32 i32 i32)
    memory.size
    table.size
    (i32.load8_u
      (i32.const 0))
    (i32.load8_u
      (i32.const 65536))
    (call_indirect (result i32)
      (i32.const 1)))
  (func (export "write") (param i32)
    (i32.store8
      (i32.const 0)
      (local.get 0))
    (global.set $g
      (local.get 0))))
