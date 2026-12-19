(module
  (type $s (struct))
  (type $a (array (ref $s)))
  (global $g (ref $s)
    (struct.new $s))
  (global $live (mut (ref $s))
    (struct.new $s))
  (table 2 eqref
    (struct.new $s))
  (elem $items eqref
    (struct.new $s)
    (array.new_fixed $a 1
      (struct.new_default $s)))
  (func (export "update")
    (global.set $live
      (struct.new $s)))
  (func (export "read") (result i32)
    (table.init $items
      (i32.const 0)
      (i32.const 0)
      (i32.const 2))
    (ref.eq
      (global.get $g)
      (table.get
        (i32.const 0)))))
