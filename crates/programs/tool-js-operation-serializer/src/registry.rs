//! The C++ serializer registry.
//!
//! The C++ keeps two globals:
//!
//! ```text
//! map<string, size_t>          st;
//! vector<std::function<void()>> serializers;
//! ```
//!
//! [`Registry`] keeps the same pair: a name-to-index map for the
//! `register_serializer` dedup and the ordered generator list that `main`
//! drains. A [`Generator`] is the captured `[=](){ generate(); }` lambda:
//! either a reflected type (its member list) or a static variant.
//!
//! Registration order is observable in the output, so every method preserves
//! the C++ order: members are initialized before their containing type is
//! registered, and a name that is already registered is skipped.

use std::collections::BTreeMap;

use crate::catalog::Catalog;
use crate::js_name::{render_alternatives, JsName};

/// One queued `generate()` call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Generator {
    /// `serializer<T>::generate()` for a reflected type.
    Type {
        /// `js_name<T>::name()`, the registry key.
        name: String,
        /// The reflected members, in `FC_REFLECT` order.
        members: Vec<(String, JsName)>,
    },
    /// `serializer<fc::static_variant<T...>>::generate()`.
    StaticVariant {
        /// The printed name (assigned or generated).
        name: String,
        /// The alternatives.
        alternatives: Vec<JsName>,
    },
}

/// `st` plus `serializers`.
#[derive(Clone, Debug, Default)]
pub struct Registry {
    names: BTreeMap<String, usize>,
    generators: Vec<Generator>,
    static_names: BTreeMap<String, String>,
    /// The C++ `static bool init` guard of each static variant.
    initialized_static_variants: std::collections::BTreeSet<String>,
}

impl Registry {
    /// An empty registry.
    pub fn new() -> Self {
        Registry::default()
    }

    /// `js_name<static_variant<T...>>::name(n)`: remember the display name.
    ///
    /// The C++ static local keeps the first assigned value; a later call
    /// returns it unchanged. Assignment before any other call is what `main`
    /// does, so the first assignment wins here too.
    pub fn assign_static_variant_name(&mut self, cpp_name: &str, name: &str) {
        self.static_names
            .entry(cpp_name.to_string())
            .or_insert_with(|| name.to_string());
    }

    /// The assigned name of a static variant, if any.
    pub fn static_variant_name(&self, cpp_name: &str) -> Option<&str> {
        self.static_names.get(cpp_name).map(String::as_str)
    }

    /// The assigned-name table, for [`JsName::render`].
    pub fn static_names(&self) -> &BTreeMap<String, String> {
        &self.static_names
    }

    /// Render one `js_name` value with the current names.
    pub fn js_name(&self, name: &JsName) -> String {
        name.render(&self.static_names)
    }

    /// `register_serializer(name, sr)`: queue it unless the name exists.
    pub fn register(&mut self, name: String, generator: Generator) -> bool {
        if self.names.contains_key(&name) {
            return false;
        }
        self.generators.push(generator);
        self.names.insert(name, self.generators.len() - 1);
        true
    }

    /// `serializer<T>::init()` for a reflected type named `cpp_name`.
    pub fn init_type(&mut self, catalog: &Catalog, cpp_name: &str) {
        let name = crate::js_name::remove_namespace(cpp_name);
        if self.names.contains_key(&name) {
            return;
        }
        let members = catalog.members(cpp_name).cloned().unwrap_or_default();
        for (_, member) in &members {
            self.init_js_name(catalog, member);
        }
        self.register(name.clone(), Generator::Type { name, members });
    }

    /// `serializer<fc::static_variant<T...>>::init()`.
    pub fn init_static_variant(&mut self, catalog: &Catalog, cpp_name: &str, alternatives: &[JsName]) {
        // An unknown alternative list is left out rather than printed empty:
        // `operation_result` is named but its alternatives are not cataloged.
        if alternatives.is_empty() {
            return;
        }
        if !self.initialized_static_variants.insert(cpp_name.to_string()) {
            return;
        }
        // The C++ visits the alternatives before it registers the variant.
        for alternative in alternatives {
            self.init_js_name(catalog, alternative);
        }
        let name = self.js_name(&JsName::StaticVariant {
            cpp_name: cpp_name.to_string(),
            alternatives: alternatives.to_vec(),
        });
        self.register(
            name.clone(),
            Generator::StaticVariant {
                name,
                alternatives: alternatives.to_vec(),
            },
        );
    }

    /// `register_member_visitor`: recurse into one member's type.
    fn init_js_name(&mut self, catalog: &Catalog, name: &JsName) {
        match name {
            JsName::Raw(cpp_name) => {
                if catalog.members(cpp_name).is_some() {
                    self.init_type(catalog, cpp_name);
                }
            }
            JsName::Optional(inner)
            | JsName::Array(inner)
            | JsName::FixedArray(_, inner)
            | JsName::FlatSet(inner)
            | JsName::Set(inner) => self.init_js_name(catalog, inner),
            JsName::Map(key, value) => {
                self.init_js_name(catalog, key);
                self.init_js_name(catalog, value);
            }
            JsName::StaticVariant {
                cpp_name,
                alternatives,
            } => self.init_static_variant(catalog, cpp_name, alternatives),
            JsName::Bytes(_)
            | JsName::ObjectIdType
            | JsName::ProtocolId(_)
            | JsName::VarUint64
            | JsName::VoteId
            | JsName::TimePointSec => {}
        }
    }

    /// The generators in registration order.
    pub fn generators(&self) -> &[Generator] {
        &self.generators
    }

    /// How many serializers were registered.
    pub fn len(&self) -> usize {
        self.generators.len()
    }

    /// Is the registry empty?
    pub fn is_empty(&self) -> bool {
        self.generators.is_empty()
    }

    /// Run every queued `generate()`, concatenating the output.
    pub fn generate(&self) -> String {
        let mut out = String::new();
        for generator in &self.generators {
            match generator {
                Generator::Type { name, members } => {
                    // serializer<T>::generate() calls remove_namespace again.
                    let name = crate::js_name::remove_namespace(name);
                    if name == "int64" {
                        continue;
                    }
                    out.push_str(&format!(
                        "export const {name} = new Serializer(\"{name}\", {{\n"
                    ));
                    for (member_name, member_type) in members {
                        out.push_str(&format!(
                            "    {member_name}: {},\n",
                            member_type.render(&self.static_names)
                        ));
                    }
                    out.push_str("});\n\n");
                }
                Generator::StaticVariant { name, alternatives } => {
                    out.push_str(&format!(
                        "var {name} = static_variant([{}\n]);\n\n",
                        render_alternatives(alternatives, &self.static_names)
                    ));
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Catalog;

    #[test]
    fn registration_dedups_by_name() {
        let mut registry = Registry::new();
        assert!(registry.register(
            "asset".to_string(),
            Generator::Type {
                name: "asset".to_string(),
                members: Vec::new(),
            }
        ));
        assert!(!registry.register(
            "asset".to_string(),
            Generator::Type {
                name: "asset".to_string(),
                members: Vec::new(),
            }
        ));
        assert_eq!(registry.len(), 1);
        assert_eq!(registry.generators().len(), 1);
    }

    #[test]
    fn a_type_is_registered_after_its_members() {
        let mut catalog = Catalog::new();
        catalog.insert(
            "graphene::protocol::asset",
            vec![("amount".to_string(), JsName::raw("int64_t"))],
        );
        catalog.insert(
            "graphene::protocol::transfer_operation",
            vec![("amount".to_string(), JsName::raw("graphene::protocol::asset"))],
        );
        let mut registry = Registry::new();
        registry.init_type(&catalog, "graphene::protocol::transfer_operation");
        let names: Vec<String> = registry
            .generators()
            .iter()
            .map(|generator| match generator {
                Generator::Type { name, .. } => name.clone(),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(
            names,
            vec![
                "graphene_protocol::asset".to_string(),
                "graphene_protocol::transfer".to_string()
            ]
        );
    }

    #[test]
    fn a_named_static_variant_prints_its_name_and_initializes_alternatives() {
        let mut catalog = Catalog::new();
        catalog.insert(
            "graphene::protocol::asset",
            vec![("amount".to_string(), JsName::raw("int64_t"))],
        );
        let mut registry = Registry::new();
        registry.assign_static_variant_name("graphene::protocol::operation", "operation");
        registry.init_static_variant(
            &catalog,
            "graphene::protocol::operation",
            &[JsName::raw("graphene::protocol::asset")],
        );
        let output = registry.generate();
        // The C++ initializes the alternatives (registering their blocks)
        // before it registers the static variant.
        assert!(output.starts_with("export const graphene_protocol_asset = new Serializer(\"graphene_protocol_asset\", {\n    amount: int64,\n});\n\n"));
        assert!(output.ends_with("var operation = static_variant([\n    graphene_protocol::asset\n]);\n\n"));
    }

    #[test]
    fn int64_has_no_serializer_block() {
        let mut catalog = Catalog::new();
        catalog.insert("graphene::protocol::int64_holder", vec![("x".to_string(), JsName::raw("int64_t"))]);
        let mut registry = Registry::new();
        registry.init_type(&catalog, "graphene::protocol::int64_holder");
        // The type's own name is not int64, so it is printed.
        assert!(registry.generate().contains("export const graphene_protocol_int64_holder"));
    }
}
