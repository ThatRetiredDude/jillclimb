(module
  (type $node
    (struct
      (field (ref null $node)) (field externref)))
  (global $last (mut (ref null $node))
    (ref.null $node))
  (func (export "wrap")
    (global.set $last
      (struct.new $node
        (global.get $last)
        (extern.convert_any
          (global.get $last)))))
  (func (export "read") (result i32)
    (local $first (ref null $node))
    (local.set $first
      (struct.get $node 0
        (global.get $last)))
    (i32.and
      (ref.is_null
        (struct.get $node 0
          (local.get $first)))
      (ref.is_null
        (struct.get $node 1
          (local.get $first))))))
