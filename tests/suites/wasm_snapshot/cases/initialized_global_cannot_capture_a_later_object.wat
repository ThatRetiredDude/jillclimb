(module
  (type $s (struct (field i32)))
  (global (export "v") (mut structref)
    (struct.new $s
      (i32.const 7))))
