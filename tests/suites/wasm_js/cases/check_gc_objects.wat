(module
  (type $s (struct))
  (type $a (array i32))
  (func (export "object") (result (ref $s))
    struct.new_default $s)
  (func (export "array") (result (ref $a))
    i32.const 1
    array.new_default $a))
