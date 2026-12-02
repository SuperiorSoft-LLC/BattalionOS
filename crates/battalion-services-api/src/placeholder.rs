// SPDX-License-Identifier: Apache-2.0
//! Placeholders in manifest values, filled at plan time.
//!
//! Service values (`env`, `run.command`, `run.entrypoint`, `discover.url`): `${secret.<name>}`, `${dep.<alias>.<key>}`,
//! `${self.<key>}`, `${target.domain}`, `${proxy.url}`. Provider templates (`provides.<cap>.provision`, `deprovision`,
//! `outputs`): `${params.<key>}`, `${binding.<key>}`, plus `${self.<key>}` and `${target.domain}`.
//!
//! An unknown placeholder fails; it never becomes an empty string. `$$` is not an escape: a lone `$` not followed by
//! `{` stays as it is.

use crate::ids::valid_name;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Placeholder {
    Secret(String),
    Dep { alias: String, key: String },
    SelfKey(String),
    TargetDomain,
    ProxyUrl,
    Param(String),
    Binding(String),
}

/// Where a template sits: a service value or a provider template.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Context {
    Service,
    Provider,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaceholderError {
    /// `${` with no closing `}`.
    Unclosed,
    /// A placeholder name this context does not know (the text inside `${}`).
    Unknown(String),
    /// The resolver had no value for it.
    Unresolved(String),
}

impl std::fmt::Display for PlaceholderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PlaceholderError::Unclosed => write!(f, "a placeholder is not closed with }}"),
            PlaceholderError::Unknown(p) => write!(f, "unknown placeholder ${{{p}}}"),
            PlaceholderError::Unresolved(p) => write!(f, "no value for placeholder ${{{p}}}"),
        }
    }
}
impl std::error::Error for PlaceholderError {}

impl Placeholder {
    /// Parse the text inside `${}` for a context.
    pub fn parse(inner: &str, ctx: Context) -> Option<Placeholder> {
        let parts: Vec<&str> = inner.split('.').collect();
        let p = match parts.as_slice() {
            ["secret", n] if valid_name(n) => Placeholder::Secret(n.to_string()),
            ["dep", a, k] if valid_name(a) && valid_name(k) => Placeholder::Dep { alias: a.to_string(), key: k.to_string() },
            ["self", k] if valid_name(k) => Placeholder::SelfKey(k.to_string()),
            ["target", "domain"] => Placeholder::TargetDomain,
            ["proxy", "url"] => Placeholder::ProxyUrl,
            ["params", k] if valid_name(k) => Placeholder::Param(k.to_string()),
            ["binding", k] if valid_name(k) => Placeholder::Binding(k.to_string()),
            _ => return None,
        };
        let ok = matches!(
            (&p, ctx),
            (Placeholder::Secret(_) | Placeholder::Dep { .. } | Placeholder::ProxyUrl, Context::Service)
                | (Placeholder::Param(_) | Placeholder::Binding(_), Context::Provider)
                | (Placeholder::SelfKey(_) | Placeholder::TargetDomain, _)
        );
        ok.then_some(p)
    }

    /// The text inside `${}`.
    pub fn text(&self) -> String {
        match self {
            Placeholder::Secret(n) => format!("secret.{n}"),
            Placeholder::Dep { alias, key } => format!("dep.{alias}.{key}"),
            Placeholder::SelfKey(k) => format!("self.{k}"),
            Placeholder::TargetDomain => "target.domain".into(),
            Placeholder::ProxyUrl => "proxy.url".into(),
            Placeholder::Param(k) => format!("params.{k}"),
            Placeholder::Binding(k) => format!("binding.{k}"),
        }
    }
}

/// Every placeholder in a template, in order. Fails on an unclosed or unknown one.
pub fn scan(template: &str, ctx: Context) -> Result<Vec<Placeholder>, PlaceholderError> {
    let mut out = Vec::new();
    let mut rest = template;
    while let Some(i) = rest.find("${") {
        let after = &rest[i + 2..];
        let end = after.find('}').ok_or(PlaceholderError::Unclosed)?;
        let inner = &after[..end];
        out.push(Placeholder::parse(inner, ctx).ok_or_else(|| PlaceholderError::Unknown(inner.to_string()))?);
        rest = &after[end + 1..];
    }
    Ok(out)
}

/// Fill a template. `resolve` answers each placeholder; `None` fails the fill (never an empty string).
pub fn fill(template: &str, ctx: Context, resolve: &dyn Fn(&Placeholder) -> Option<String>) -> Result<String, PlaceholderError> {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(i) = rest.find("${") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let end = after.find('}').ok_or(PlaceholderError::Unclosed)?;
        let inner = &after[..end];
        let p = Placeholder::parse(inner, ctx).ok_or_else(|| PlaceholderError::Unknown(inner.to_string()))?;
        out.push_str(&resolve(&p).ok_or_else(|| PlaceholderError::Unresolved(inner.to_string()))?);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}
