"""Crate names for libraries under //lib."""

load("//build:rust.bzl", "interpreter_library")

NAMESPACE = "climb"

def shared_library(name, **kwargs):
    interpreter_library(name = name, namespace = NAMESPACE, **kwargs)
