//! Parser, validator, and Rust/JS code generator for Project Redfin `.sidl` interfaces.

pub mod ast;
pub mod codegen_js;
pub mod codegen_rust;
pub mod parser;
pub mod validate;

use std::fs;
use std::path::Path;

pub use ast::{EventDef, FieldDef, MethodDef, ServiceDef, StructDef, TypeRef};
pub use codegen_js::{
    generate_all_js, generate_core_js, generate_service_js, generate_session_js,
};
pub use codegen_rust::generate_rust;
pub use parser::parse_service;
pub use validate::validate_service;

/// Errors emitted during `.sidl` parsing, validation, or file loading.
#[derive(Debug, thiserror::Error)]
pub enum SidlError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("parse error at {line}:{col}: {message}")]
    Parse {
        line: usize,
        col: usize,
        message: String,
    },
    #[error("validation error: {0}")]
    Validation(String),
}

/// Parse and semantically validate a `.sidl` source string.
pub fn parse_and_validate(input: &str) -> Result<ServiceDef, SidlError> {
    let svc = parse_service(input)?;
    validate_service(&svc)?;
    Ok(svc)
}

/// Load, parse, and validate all `.sidl` files in a directory sorted by filename.
pub fn load_dir(dir: impl AsRef<Path>) -> Result<Vec<ServiceDef>, SidlError> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) == Some("sidl") {
            paths.push(path);
        }
    }
    paths.sort();

    let mut services = Vec::with_capacity(paths.len());
    for path in paths {
        let text = fs::read_to_string(&path)?;
        services.push(parse_and_validate(&text)?);
    }
    Ok(services)
}
