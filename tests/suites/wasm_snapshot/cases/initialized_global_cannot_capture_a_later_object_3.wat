(module
  (type $s (struct (field i32)))
  (import "" "g" (global $g structref))
  (global (export "v") structref
    (struct.new $s
      (i32.const 99)))
  (func (export "read") (result i32)
    (struct.get $s 0
      (ref.cast (ref $s)
        (global.get $g)))))
