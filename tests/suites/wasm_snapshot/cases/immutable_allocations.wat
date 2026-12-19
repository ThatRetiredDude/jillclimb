(module
  (type $s (struct))
  (global $a eqref
    (struct.new_default $s))
  (global $b eqref
    (struct.new $s))
  (global $alias eqref
    (global.get $a))
  (type $v (array i32))
  (global eqref
    (array.new_default $v
      (i32.const 1)))
  (global eqref
    (array.new_fixed $v 1
      (i32.const 2)))
  (global $mutable (mut eqref)
    (array.new $v
      (i32.const 1)
      (i32.const 0)))
  (type $box (struct (field eqref)))
  (global eqref
    (struct.new $box
      (struct.new $s)))
  (global (mut eqref)
    (struct.new $s))
  (func (export "same") (result i32)
    (drop
      (struct.new $s))
    (global.set $mutable
      (global.get $a))
    (ref.eq
      (global.get $alias)
      (global.get $b))))
