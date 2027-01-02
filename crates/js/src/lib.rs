//! A JavaScript engine written from the ECMAScript specification.

pub mod ast;
pub mod atoms;
pub mod bigint;
pub mod builtins;
pub mod code;
pub mod compiler;
pub mod convert;
pub mod heap;
mod interp;
mod jit;
pub mod lexer;
pub mod module;
pub mod number;
pub mod object;
pub mod parser;
mod proxy;
pub mod regex;
mod roomy;
pub mod scope;
pub mod shared;
pub mod string;
pub mod vm;
pub mod wasm;
