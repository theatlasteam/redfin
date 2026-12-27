//! Typed AST for Project Redfin `.sidl` service definitions.

/// A parsed `.sidl` service interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceDef {
    pub name: String,
    pub interface_id: String,
    pub capability: String,
    pub structs: Vec<StructDef>,
    pub methods: Vec<MethodDef>,
    pub events: Vec<EventDef>,
}

/// Struct declaration inside a service block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructDef {
    pub name: String,
    pub fields: Vec<FieldDef>,
}

/// Named, typed field or parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldDef {
    pub name: String,
    pub ty: TypeRef,
}

/// RPC method declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodDef {
    pub name: String,
    pub params: Vec<FieldDef>,
    pub return_type: TypeRef,
    pub capability: Option<String>,
}

/// Broadcast event declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventDef {
    pub name: String,
    pub params: Vec<FieldDef>,
}

/// Type reference in `.sidl` signatures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeRef {
    Bool,
    U32,
    I32,
    U64,
    I64,
    F64,
    String,
    Value,
    Unit,
    Vec(Box<TypeRef>),
    Option(Box<TypeRef>),
    Named(String),
}

impl TypeRef {
    /// Format as an idiomatic Rust type signature.
    pub fn to_rust(&self) -> String {
        match self {
            Self::Bool => "bool".to_string(),
            Self::U32 => "u32".to_string(),
            Self::I32 => "i32".to_string(),
            Self::U64 => "u64".to_string(),
            Self::I64 => "i64".to_string(),
            Self::F64 => "f64".to_string(),
            Self::String => "String".to_string(),
            Self::Value => "serde_json::Value".to_string(),
            Self::Unit => "()".to_string(),
            Self::Vec(inner) => format!("Vec<{}>", inner.to_rust()),
            Self::Option(inner) => format!("Option<{}>", inner.to_rust()),
            Self::Named(name) => name.clone(),
        }
    }

    /// Format as a JSDoc type annotation.
    pub fn to_jsdoc(&self) -> String {
        match self {
            Self::Bool => "boolean".to_string(),
            Self::U32 | Self::I32 | Self::U64 | Self::I64 | Self::F64 => "number".to_string(),
            Self::String => "string".to_string(),
            Self::Value => "any".to_string(),
            Self::Unit => "void".to_string(),
            Self::Vec(inner) => format!("Array<{}>", inner.to_jsdoc()),
            Self::Option(inner) => format!("({})|null", inner.to_jsdoc()),
            Self::Named(name) => name.clone(),
        }
    }
}
