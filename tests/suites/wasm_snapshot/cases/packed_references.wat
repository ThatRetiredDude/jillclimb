(module
  (type $chars (array (mut i16)))
  (global (export "g") (ref $chars)
    (array.new_default $chars
      (i32.const 2))))
