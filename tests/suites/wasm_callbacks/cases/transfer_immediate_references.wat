(module
  (func (export "echo")
    (param externref anyref anyref funcref) (result externref anyref anyref funcref)
    local.get 0
    local.get 1
    local.get 2
    local.get 3))
