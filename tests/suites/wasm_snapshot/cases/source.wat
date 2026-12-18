(module
  (import "app" "effect" (func $effect (param i32) (result i32)))
  (export "effect" (func $effect))
  (tag (export "tag") (param i32))
  (memory (export "mem") 1 2)
  (table (export "tab") 1 2 funcref)
  (global $g (export "g") (mut i32)
    (i32.const 0))
  (data
    (i32.const 0) "A")
  (data $pass "B")
  (elem $elems func $f)
  (func $f (result i32)
    (global.get $g))
  (func $init
    (global.set $g
      (call $effect
        (i32.const 2))))
  (start $init)
  (func (export "seed")
    (drop
      (memory.grow
        (i32.const 1)))
    (drop
      (table.grow
        (ref.null func)
        (i32.const 1)))
    (memory.init $pass
      (i32.const 65536)
      (i32.const 0)
      (i32.const 1))
    (data.drop $pass)
    (table.init $elems
      (i32.const 1)
      (i32.const 0)
      (i32.const 1))
    (elem.drop $elems))
  (func (export "data")
    (memory.init $pass
      (i32.const 0)
      (i32.const 0)
      (i32.const 1)))
  (func (export "elem")
    (table.init $elems
      (i32.const 0)
      (i32.const 0)
      (i32.const 1))))
