//! The `js_name` family of the C++ generator, plus the string helpers.
//!
//! `remove_namespace` is the C++ function of the same name: it strips a
//! trailing `_operation`, `_t`, `_object` or `_type`, then a leading
//! `graphene::chain`, `graphene::db`, `std` or `fc` namespace, and finally
//! replaces the *first* `::` with `_`.
//!
//! [`JsName`] is the runtime form of the C++ `js_name<T>` template
//! specializations. Its [`JsName::render`] takes the table of static-variant
//! names because a static variant prints its assigned name when it has one
//! and its generated `static_variant([..])` text otherwise, exactly like the
//! function-local `static const std::string name` in the C++.

use std::collections::BTreeMap;

/// `remove_tail_if(str, c, match)`: drop the last `c` and what follows when
/// what follows is `match`.
pub fn remove_tail_if(text: &str, separator: char, matching: &str) -> String {
    match text.rfind(separator) {
        Some(last) => {
            if &text[last + separator.len_utf8()..] == matching {
                text[..last].to_string()
            } else {
                text.to_string()
            }
        }
        None => text.to_string(),
    }
}

/// `remove_namespace_if(str, match)`: drop everything up to and including
/// `match` plus two characters (the `::`), wherever `match` occurs.
pub fn remove_namespace_if(text: &str, matching: &str) -> String {
    match text.find(matching) {
        Some(position) => {
            let start = position + matching.len() + 2;
            if start <= text.len() {
                text[start..].to_string()
            } else {
                String::new()
            }
        }
        None => text.to_string(),
    }
}

/// The C++ `remove_namespace`.
pub fn remove_namespace(text: &str) -> String {
    let mut result = remove_tail_if(text, '_', "operation");
    result = remove_tail_if(&result, '_', "t");
    result = remove_tail_if(&result, '_', "object");
    result = remove_tail_if(&result, '_', "type");
    result = remove_namespace_if(&result, "graphene::chain");
    result = remove_namespace_if(&result, "graphene::db");
    result = remove_namespace_if(&result, "std");
    result = remove_namespace_if(&result, "fc");
    if let Some(position) = result.find(':') {
        if position + 2 <= result.len() {
            result.replace_range(position..position + 2, "_");
        }
    }
    result
}

/// A `js_name<T>` value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JsName {
    /// A C++ type name; rendered through [`remove_namespace`].
    Raw(String),
    /// `bytes(N)`.
    Bytes(usize),
    /// `optional(T)`.
    Optional(Box<JsName>),
    /// `array(T)`.
    Array(Box<JsName>),
    /// `fixed_array N, T`.
    FixedArray(usize, Box<JsName>),
    /// `set(T)` for `fc::flat_set`.
    FlatSet(Box<JsName>),
    /// `set T` for `std::set` (no parentheses in the C++).
    Set(Box<JsName>),
    /// `map(K, V)`.
    Map(Box<JsName>, Box<JsName>),
    /// `fc::static_variant` with its C++ type name and alternatives.
    StaticVariant {
        /// The C++ type name, the key of the assigned-name table.
        cpp_name: String,
        /// The alternatives, in order.
        alternatives: Vec<JsName>,
    },
    /// `object_id_type`.
    ObjectIdType,
    /// `protocol_id_type("name")`.
    ProtocolId(String),
    /// `varuint64`.
    VarUint64,
    /// `vote_id`.
    VoteId,
    /// `time_point_sec`.
    TimePointSec,
}

impl JsName {
    /// A raw C++ type name.
    pub fn raw(name: &str) -> JsName {
        JsName::Raw(name.to_string())
    }

    /// Render with the assigned static-variant names.
    pub fn render(&self, static_names: &BTreeMap<String, String>) -> String {
        match self {
            JsName::Raw(name) => remove_namespace(name),
            JsName::Bytes(size) => format!("bytes({size})"),
            JsName::Optional(inner) => format!("optional({})", inner.render(static_names)),
            JsName::Array(inner) => format!("array({})", inner.render(static_names)),
            JsName::FixedArray(size, inner) => {
                format!("fixed_array {size}, {}", inner.render(static_names))
            }
            JsName::FlatSet(inner) => format!("set({})", inner.render(static_names)),
            JsName::Set(inner) => format!("set {}", inner.render(static_names)),
            JsName::Map(key, value) => format!(
                "map({}, {})",
                key.render(static_names),
                value.render(static_names)
            ),
            JsName::StaticVariant {
                cpp_name,
                alternatives,
            } => match static_names.get(cpp_name) {
                Some(name) => name.clone(),
                None => render_unnamed_static_variant(alternatives, static_names),
            },
            JsName::ObjectIdType => "object_id_type".to_string(),
            JsName::ProtocolId(name) => format!("protocol_id_type(\"{name}\")"),
            JsName::VarUint64 => "varuint64".to_string(),
            JsName::VoteId => "vote_id".to_string(),
            JsName::TimePointSec => "time_point_sec".to_string(),
        }
    }
}

/// `js_sv_name<T...>::name()`: each alternative on its own indented line,
/// separated by commas.
pub fn render_alternatives(
    alternatives: &[JsName],
    static_names: &BTreeMap<String, String>,
) -> String {
    let mut out = String::new();
    for (index, alternative) in alternatives.iter().enumerate() {
        out.push_str("\n    ");
        out.push_str(&alternative.render(static_names));
        if index != alternatives.len() - 1 {
            out.push(',');
        }
    }
    out
}

/// The unnamed `js_name<static_variant<T...>>::name()` text, including its
/// trailing semicolon (the C++ returns `"static_variant([" + .. + "\n]);"`).
pub fn render_unnamed_static_variant(
    alternatives: &[JsName],
    static_names: &BTreeMap<String, String>,
) -> String {
    if alternatives.is_empty() {
        return "static_variant([]);".to_string();
    }
    format!(
        "static_variant([{}\n]);",
        render_alternatives(alternatives, static_names)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remove_tail_only_matches_the_tail() {
        assert_eq!(remove_tail_if("foo_operation", '_', "operation"), "foo");
        assert_eq!(remove_tail_if("foo_operations", '_', "operation"), "foo_operations");
        assert_eq!(remove_tail_if("foo", '_', "operation"), "foo");
        assert_eq!(remove_tail_if("int64_t", '_', "t"), "int64");
    }

    #[test]
    fn remove_namespace_if_cuts_at_the_match() {
        assert_eq!(remove_namespace_if("std::vector<int>", "std"), "vector<int>");
        assert_eq!(remove_namespace_if("fc::sha256", "fc"), "sha256");
        assert_eq!(remove_namespace_if("graphene::chain::account_object", "graphene::chain"), "account_object");
        assert_eq!(remove_namespace_if("nothing", "std"), "nothing");
    }

    #[test]
    fn remove_namespace_matches_the_cpp_steps() {
        // _operation is stripped, then the first :: becomes _.
        assert_eq!(
            remove_namespace("graphene::protocol::transfer_operation"),
            "graphene_protocol::transfer"
        );
        // _object is stripped and the graphene::chain prefix goes away.
        assert_eq!(
            remove_namespace("graphene::chain::account_object"),
            "account"
        );
        // _type is stripped.
        assert_eq!(remove_namespace("graphene::protocol::public_key_type"), "graphene_protocol::public_key");
        // _t is stripped, which is why int64_t becomes int64.
        assert_eq!(remove_namespace("int64_t"), "int64");
        assert_eq!(remove_namespace("uint16_t"), "uint16");
        // std:: is removed entirely (substr(match.size() + 2)); the _t inside
        // the template argument is not a tail, because ">" follows it.
        assert_eq!(remove_namespace("std::vector<uint8_t>"), "vector<uint8_t>");
        // A name with no namespace is unchanged.
        assert_eq!(remove_namespace("bool"), "bool");
    }

    #[test]
    fn container_names_nest() {
        let name = JsName::Array(Box::new(JsName::Optional(Box::new(JsName::Bytes(20)))));
        assert_eq!(name.render(&BTreeMap::new()), "array(optional(bytes(20)))");
        let map = JsName::Map(
            Box::new(JsName::ProtocolId("account".to_string())),
            Box::new(JsName::FixedArray(4, Box::new(JsName::raw("uint8_t")))),
        );
        assert_eq!(
            map.render(&BTreeMap::new()),
            "map(protocol_id_type(\"account\"), fixed_array 4, uint8)"
        );
    }

    #[test]
    fn a_flat_set_has_parentheses_and_a_std_set_does_not() {
        let flat = JsName::FlatSet(Box::new(JsName::raw("graphene::protocol::future_extensions")));
        let set = JsName::Set(Box::new(JsName::raw("uint8_t")));
        assert_eq!(
            flat.render(&BTreeMap::new()),
            "set(graphene_protocol::future_extensions)"
        );
        assert_eq!(set.render(&BTreeMap::new()), "set uint8");
        let named = JsName::FlatSet(Box::new(JsName::StaticVariant {
            cpp_name: "graphene::protocol::future_extensions".to_string(),
            alternatives: Vec::new(),
        }));
        let mut names = BTreeMap::new();
        names.insert(
            "graphene::protocol::future_extensions".to_string(),
            "future_extensions".to_string(),
        );
        assert_eq!(named.render(&names), "set(future_extensions)");
    }

    #[test]
    fn an_assigned_static_variant_prints_its_name() {
        let variant = JsName::StaticVariant {
            cpp_name: "graphene::protocol::operation".to_string(),
            alternatives: vec![JsName::raw("graphene::protocol::transfer_operation")],
        };
        let mut names = BTreeMap::new();
        names.insert("graphene::protocol::operation".to_string(), "operation".to_string());
        assert_eq!(variant.render(&names), "operation");
        assert_eq!(
            variant.render(&BTreeMap::new()),
            "static_variant([\n    graphene_protocol::transfer\n]);"
        );
    }

    #[test]
    fn an_empty_static_variant_is_the_cpp_special_case() {
        assert_eq!(
            render_unnamed_static_variant(&[], &BTreeMap::new()),
            "static_variant([]);"
        );
    }
}
