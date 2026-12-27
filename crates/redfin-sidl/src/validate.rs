//! Semantic validation for parsed `.sidl` services.

use std::collections::BTreeSet;

use redfin_sdk::Capability;

use crate::SidlError;
use crate::ast::{ServiceDef, TypeRef};

/// Validate names, type references, and capability strings inside a `ServiceDef`.
pub fn validate_service(service: &ServiceDef) -> Result<(), SidlError> {
    if service.name.trim().is_empty() {
        return Err(SidlError::Validation("service name must not be empty".into()));
    }
    if service.interface_id.trim().is_empty() {
        return Err(SidlError::Validation(
            "service interface_id must not be empty".into(),
        ));
    }
    if !Capability::is_valid_str(&service.capability) {
        return Err(SidlError::Validation(format!(
            "invalid service capability '{}' in '{}'",
            service.capability, service.name
        )));
    }

    let mut struct_names = BTreeSet::new();
    for st in &service.structs {
        if !struct_names.insert(st.name.as_str()) {
            return Err(SidlError::Validation(format!(
                "duplicate struct '{}' in service '{}'",
                st.name, service.name
            )));
        }
        let mut field_names = BTreeSet::new();
        for f in &st.fields {
            if !field_names.insert(f.name.as_str()) {
                return Err(SidlError::Validation(format!(
                    "duplicate field '{}' in struct '{}.{}'",
                    f.name, service.name, st.name
                )));
            }
        }
    }

    // Validate struct field type references after all structs are collected
    // so forward references between structs work cleanly.
    for st in &service.structs {
        for f in &st.fields {
            check_type(&f.ty, &struct_names, &service.name, &st.name)?;
        }
    }

    let mut method_names = BTreeSet::new();
    for m in &service.methods {
        if !method_names.insert(m.name.as_str()) {
            return Err(SidlError::Validation(format!(
                "duplicate method '{}' in service '{}'",
                m.name, service.name
            )));
        }
        if let Some(cap) = &m.capability
            && !Capability::is_valid_str(cap)
        {
            return Err(SidlError::Validation(format!(
                "invalid capability '{cap}' on method '{}.{}'",
                service.name, m.name
            )));
        }
        let mut param_names = BTreeSet::new();
        for p in &m.params {
            if !param_names.insert(p.name.as_str()) {
                return Err(SidlError::Validation(format!(
                    "duplicate parameter '{}' in method '{}.{}'",
                    p.name, service.name, m.name
                )));
            }
            check_type(&p.ty, &struct_names, &service.name, &m.name)?;
        }
        check_type(&m.return_type, &struct_names, &service.name, &m.name)?;
    }

    let mut event_names = BTreeSet::new();
    for ev in &service.events {
        if !event_names.insert(ev.name.as_str()) {
            return Err(SidlError::Validation(format!(
                "duplicate event '{}' in service '{}'",
                ev.name, service.name
            )));
        }
        let mut param_names = BTreeSet::new();
        for p in &ev.params {
            if !param_names.insert(p.name.as_str()) {
                return Err(SidlError::Validation(format!(
                    "duplicate parameter '{}' in event '{}.{}'",
                    p.name, service.name, ev.name
                )));
            }
            check_type(&p.ty, &struct_names, &service.name, &ev.name)?;
        }
    }

    Ok(())
}

fn check_type(
    ty: &TypeRef,
    known_structs: &BTreeSet<&str>,
    service_name: &str,
    context: &str,
) -> Result<(), SidlError> {
    match ty {
        TypeRef::Vec(inner) | TypeRef::Option(inner) => {
            check_type(inner, known_structs, service_name, context)
        }
        TypeRef::Named(name) => {
            if !known_structs.contains(name.as_str()) {
                return Err(SidlError::Validation(format!(
                    "unknown type '{name}' referenced in '{service_name}.{context}'"
                )));
            }
            Ok(())
        }
        _ => Ok(()),
    }
}
