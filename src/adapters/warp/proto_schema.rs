//! Field-number → name lookup for Warp's protobuf `Task` schema.
//!
//! The Warp protos (`warpdotdev/warp-proto-apis`) are AGPL-3.0, so this binary
//! ships neither the `.proto` files nor a table derived from them: the table is
//! built at run time ([`super::proto_parse`]) from protos downloaded for the
//! user's own run ([`super::proto_fetch`]) and installed for the process.
//! Without it every Warp protobuf path keeps its numbered form with
//! `meta.confidence: "schema-mismatch"` — correct, just less readable. The
//! other sources never use it.

use std::sync::OnceLock;

use super::proto_parse::OwnedTable;

/// Whether a field holds a nested message or a leaf (scalar, string, enum).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Message,
    Leaf,
}

/// One field of a message type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldInfo {
    pub number: u32,
    pub name: &'static str,
    pub kind: Kind,
    /// Full name of the nested message type (message fields only).
    pub child: Option<&'static str>,
    /// Name of the oneof the field belongs to, if any.
    pub oneof: Option<&'static str>,
}

/// One message type and its fields (sorted by number).
#[derive(Clone, Copy, Debug)]
pub struct TypeEntry {
    pub name: &'static str,
    pub fields: &'static [FieldInfo],
}

/// A schema: message types sorted by full name.
#[derive(Clone, Copy, Debug)]
pub struct Schema {
    pub types: &'static [TypeEntry],
}

impl Schema {
    pub fn field(&self, type_name: &str, number: u32) -> Option<&'static FieldInfo> {
        let i = self.types.binary_search_by(|t| t.name.cmp(type_name)).ok()?;
        let fields = self.types[i].fields;
        fields
            .binary_search_by(|f| f.number.cmp(&number))
            .ok()
            .map(|j| &fields[j])
    }
}

pub const ROOT_TYPE: &str = "warp.multi_agent.v1.Task";

/// A table with no type: every Warp protobuf path keeps its numbered form.
#[cfg(not(test))]
static EMPTY: Schema = Schema { types: &[] };

/// The schema the overlay uses once [`install`] ran for this process.
static INSTALLED: OnceLock<&'static Schema> = OnceLock::new();

/// Make `table` the schema of this process (first call wins). The table lives
/// as long as the process, as a compiled-in one would.
pub fn install(table: &OwnedTable) {
    let _ = INSTALLED.set(leak(table));
}

fn leak(table: &OwnedTable) -> &'static Schema {
    let leak_str = |s: &str| -> &'static str { Box::leak(s.to_string().into_boxed_str()) };
    let types: Vec<TypeEntry> = table
        .iter()
        .map(|(name, fields)| {
            let fields: Vec<FieldInfo> = fields
                .values()
                .map(|f| FieldInfo {
                    number: f.number,
                    name: leak_str(&f.name),
                    kind: f.kind,
                    child: f.child.as_deref().map(leak_str),
                    oneof: f.oneof.as_deref().map(leak_str),
                })
                .collect();
            TypeEntry {
                name: leak_str(name),
                fields: Box::leak(fields.into_boxed_slice()),
            }
        })
        .collect();
    Box::leak(Box::new(Schema {
        types: Box::leak(types.into_boxed_slice()),
    }))
}

/// The schema the overlay uses: the installed one (empty when none was), or
/// under `cargo test` the small hand-trimmed test schema.
pub fn active_schema() -> &'static Schema {
    #[cfg(test)]
    {
        &crate::tests::fixtures::test_proto_schema::TEST_SCHEMA
    }
    #[cfg(not(test))]
    {
        INSTALLED.get().copied().unwrap_or(&EMPTY)
    }
}
