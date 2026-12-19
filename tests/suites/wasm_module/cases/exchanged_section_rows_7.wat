(module
  (type $t (func (result i32)))
  (table 1 funcref)
  (global $called (mut i32)
    (i32.const 0))
  (func $a (export "read") (type $t)
    global.get $called
    if (result i32)
      i32.const 7
    else
      i32.const 1
      global.set $called
      i32.const 0
      call_indirect (type $t)
    end)
  (func $b (type $t)
    i32.const 9)
  (elem
    (i32.const 0) func $a)
  (elem
    (i32.const 0) func $b)
  (elem func))
