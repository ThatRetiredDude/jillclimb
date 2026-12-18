(module
  (import "" "" (func $callback (param i32) (result i32)))
  (export "callback" (func $callback))
  (tag $e (export "tag") (param i32))
  (global $g (export "g") (mut i32)
    (i32.const 0))
  (memory (export "mem") 1 1)
  (table (export "tab") 1 2 funcref)
  (func $init
    (global.set $g
      (call $callback
        (i32.const 10))))
  (start $init)
  (func (export "tail") (result i32)
    (return_call $callback
      (i32.const 8)))
  (func (export "outer") (result i32)
    i32.const 2
    (block $caught (result i32)
      (try_table (result i32) (catch $e $caught)
        (call $callback
          (i32.const 3))))
    i32.add)
  (func (export "grow")
    (drop
      (memory.grow
        (i32.const 0))))
  (func (export "throw")
    (throw $e
      (i32.const 40)))
  (func (export "trap")
    unreachable))
