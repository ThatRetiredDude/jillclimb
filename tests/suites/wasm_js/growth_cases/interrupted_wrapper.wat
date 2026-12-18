(module
  (type $item (struct))
  (table (export "items") 1 (ref null $item))
  (func $init
    i32.const 0
    struct.new $item
    table.set)
  (start $init))
