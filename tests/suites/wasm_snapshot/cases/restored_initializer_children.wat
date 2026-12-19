(module
  (type $leaf (struct))
  (type $pair (array (ref $leaf)))
  (type $node (struct (field (ref $pair))))
  (type $mutable (struct (field (mut (ref $leaf)))))
  (global $empty (ref $pair)
    (array.new_fixed $pair 0))
  (global $node (ref $node)
    (struct.new $node
      (array.new_fixed $pair 2
        (struct.new $leaf)
        (struct.new $leaf))))
  (global $mutable (ref $mutable)
    (struct.new $mutable
      (struct.new $leaf)))
  (table 1 (ref null $node))
  (elem $items (ref $node)
    (struct.new $node
      (array.new_fixed $pair 1
        (struct.new $leaf))))
  (func (export "passive") (result i32)
    (table.init $items
      (i32.const 0)
      (i32.const 0)
      (i32.const 1))
    (array.len
      (struct.get $node 0
        (table.get
          (i32.const 0)))))
  (func $get (param i32) (result (ref $leaf))
    (array.get $pair
      (struct.get $node 0
        (global.get $node))
      (local.get 0)))
  (func (export "update")
    (struct.set $mutable 0
      (global.get $mutable)
      (call $get
        (i32.const 0))))
  (func (export "read") (result i32)
    (ref.eq
      (struct.get $mutable 0
        (global.get $mutable))
      (call $get
        (i32.const 1)))))
