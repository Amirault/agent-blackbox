//! Warp `.proto` text → field-number/name table, built at run time.
//!
//! Applies the preprocessing upstream's Rust build applies (`edition = "2023"`
//! becomes `syntax = "proto3"`; `option features.*`, the `go_features.proto`
//! import and `reserved` declarations are dropped), parses `task.proto` and every
//! file it imports, and resolves field types the way protobufjs does. The protos
//! themselves (AGPL-3.0) are never part of this binary: [`super::proto_fetch`]
//! downloads them for the user's own run.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::BuildHasher;

use super::proto_schema::Kind;

/// One field of the table, owned (see [`super::proto_schema::leak`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnedField {
    pub number: u32,
    pub name: String,
    pub kind: Kind,
    pub child: Option<String>,
    pub oneof: Option<String>,
}

/// The table: message full name → its fields by number.
pub type OwnedTable = BTreeMap<String, BTreeMap<u32, OwnedField>>;

/// Build the table from the protos (`<name>.proto` → text, plus
/// `google/protobuf/descriptor.proto`), rooted at `root_file` / `root_type`.
pub fn build_table<S: BuildHasher>(
    sources: &HashMap<String, String, S>,
    root_file: &str,
    root_type: &str,
) -> Result<OwnedTable, String> {
    let mut defs = Definitions::default();
    let mut queue = vec![root_file.to_string()];
    let mut loaded = HashSet::new();
    while let Some(file) = queue.pop() {
        if !loaded.insert(file.clone()) {
            continue;
        }
        let text = match sources.get(&file) {
            Some(text) if file.starts_with("google/") => text.clone(),
            Some(text) => preprocess(text),
            None => match common_definition(&file) {
                Some(text) => text.to_string(),
                None => continue,
            },
        };
        let mut parser = Parser {
            tokens: tokenize(&text),
            pos: 0,
            error: None,
        };
        let imports = parser.parse_file(&mut defs);
        if let Some(error) = parser.error {
            return Err(format!("{file}: {error}"));
        }
        queue.extend(imports);
    }
    let mut table = OwnedTable::new();
    for (full, (scope, fields)) in &defs.messages {
        let entries = table.entry(full.clone()).or_default();
        for field in fields {
            entries.insert(field.number, owned_field(&defs, field, &field.name, scope));
        }
    }
    for (extendee, scope, field) in &defs.extensions {
        let Resolved::Message(target) = resolve(&defs, extendee, scope) else {
            continue;
        };
        let name = format!(".{}", qualify(scope, &field.name));
        let owned = owned_field(&defs, field, &name, scope);
        table.entry(target).or_default().insert(field.number, owned);
    }
    if !table.contains_key(root_type) {
        return Err(format!("root type {root_type} not found in the protos"));
    }
    Ok(table)
}

fn owned_field(defs: &Definitions, field: &FieldDef, name: &str, scope: &str) -> OwnedField {
    let (kind, child) = match resolve(defs, &field.type_name, scope) {
        Resolved::Message(child) => (Kind::Message, Some(child)),
        Resolved::Leaf => (Kind::Leaf, None),
    };
    OwnedField {
        number: field.number,
        name: name.to_string(),
        kind,
        child,
        oneof: field.oneof.clone(),
    }
}

/// protobufjs' built-in definitions of the common well-known types
/// (`src/common.js`), as proto text. Note the camelCase `Value` fields.
fn common_definition(name: &str) -> Option<&'static str> {
    Some(match name {
        "google/protobuf/any.proto" => {
            "syntax = \"proto3\"; package google.protobuf; message Any { string type_url = 1; bytes value = 2; }"
        }
        "google/protobuf/duration.proto" => {
            "syntax = \"proto3\"; package google.protobuf; message Duration { int64 seconds = 1; int32 nanos = 2; }"
        }
        "google/protobuf/timestamp.proto" => {
            "syntax = \"proto3\"; package google.protobuf; message Timestamp { int64 seconds = 1; int32 nanos = 2; }"
        }
        "google/protobuf/empty.proto" => "syntax = \"proto3\"; package google.protobuf; message Empty { }",
        "google/protobuf/struct.proto" => {
            "syntax = \"proto3\"; package google.protobuf;
             message Struct { map<string, Value> fields = 1; }
             message Value { oneof kind { NullValue nullValue = 1; double numberValue = 2; string stringValue = 3;
               bool boolValue = 4; Struct structValue = 5; ListValue listValue = 6; } }
             enum NullValue { NULL_VALUE = 0; }
             message ListValue { repeated Value values = 1; }"
        }
        "google/protobuf/wrappers.proto" => {
            "syntax = \"proto3\"; package google.protobuf;
             message DoubleValue { double value = 1; } message FloatValue { float value = 1; }
             message Int64Value { int64 value = 1; } message UInt64Value { uint64 value = 1; }
             message Int32Value { int32 value = 1; } message UInt32Value { uint32 value = 1; }
             message BoolValue { bool value = 1; } message StringValue { string value = 1; }
             message BytesValue { bytes value = 1; }"
        }
        _ => return None,
    })
}

const SCALARS: [&str; 15] = [
    "double", "float", "int32", "int64", "uint32", "uint64", "sint32", "sint64", "fixed32", "fixed64", "sfixed32",
    "sfixed64", "bool", "string", "bytes",
];

/// Mirror the preprocessing of upstream's Rust build with plain string operations.
fn preprocess(content: &str) -> String {
    let kept: Vec<&str> = content
        .split('\n')
        .filter(|line| {
            let t = line.trim();
            !(t.starts_with("option features")
                || t == "import \"google/protobuf/go_features.proto\";"
                || t.starts_with("reserved ")
                || t == "reserved")
        })
        .collect();
    kept.join("\n")
        .replacen("edition = \"2023\";", "syntax = \"proto3\";", 1)
}

// ------------------------------------------------------------------ tokenizer

fn tokenize(src: &str) -> Vec<String> {
    let chars: Vec<char> = src.chars().collect();
    let at = |i: usize| chars.get(i).copied();
    let collect = |start: usize, end: usize| -> String { chars.get(start..end).unwrap_or_default().iter().collect() };
    let mut tokens = Vec::new();
    let mut i = 0;
    while let Some(c) = at(i) {
        if c.is_whitespace() {
            i += 1;
        } else if c == '/' && at(i + 1) == Some('/') {
            while at(i).is_some_and(|x| x != '\n') {
                i += 1;
            }
        } else if c == '/' && at(i + 1) == Some('*') {
            i += 2;
            while let (Some(a), Some(b)) = (at(i), at(i + 1)) {
                if a == '*' && b == '/' {
                    break;
                }
                i += 1;
            }
            i += 2;
        } else if c == '"' || c == '\'' {
            let start = i;
            i += 1;
            while let Some(x) = at(i)
                && x != c
            {
                if x == '\\' {
                    i += 1;
                }
                i += 1;
            }
            i += 1;
            tokens.push(collect(start, i.min(chars.len())));
        } else if c.is_alphanumeric() || c == '_' || c == '.' {
            let start = i;
            while let Some(x) = at(i)
                && (x.is_alphanumeric() || matches!(x, '_' | '.' | '-' | '+'))
            {
                if matches!(x, '-' | '+') && i > start && !matches!(at(i - 1), Some('e' | 'E')) {
                    break;
                }
                i += 1;
            }
            tokens.push(collect(start, i));
        } else {
            tokens.push(c.to_string());
            i += 1;
        }
    }
    tokens
}

// ------------------------------------------------------------------ parser

#[derive(Clone, Debug)]
struct FieldDef {
    name: String,
    number: u32,
    type_name: String,
    oneof: Option<String>,
}

#[derive(Default)]
struct Definitions {
    /// message full name -> (scope used for resolution, fields)
    messages: BTreeMap<String, (String, Vec<FieldDef>)>,
    enums: HashSet<String>,
    /// (extendee, scope, field)
    extensions: Vec<(String, String, FieldDef)>,
}

struct Parser {
    tokens: Vec<String>,
    pos: usize,
    /// The first syntax error met; parsing stops consuming once set.
    error: Option<String>,
}

impl Parser {
    fn peek(&self) -> &str {
        self.tokens.get(self.pos).map_or("", String::as_str)
    }

    fn next(&mut self) -> String {
        let t = self.peek().to_string();
        self.pos += 1;
        t
    }

    fn at_end(&self) -> bool {
        self.pos >= self.tokens.len() || self.error.is_some()
    }

    fn fail(&mut self, message: String) {
        if self.error.is_none() {
            self.error = Some(message);
        }
        self.pos = self.tokens.len();
    }

    fn expect(&mut self, wanted: &str) {
        let got = self.next();
        if got != wanted {
            self.fail(format!("expected `{wanted}`, found `{got}` near token {}", self.pos));
        }
    }

    /// Skip to the end of the current statement (`;`) or balanced block.
    fn skip_statement(&mut self) {
        let mut depth = 0;
        while self.pos < self.tokens.len() {
            let t = self.next();
            match t.as_str() {
                "{" => depth += 1,
                "}" => {
                    depth -= 1;
                    if depth <= 0 {
                        return;
                    }
                }
                ";" if depth == 0 => return,
                _ => {}
            }
        }
    }

    fn skip_field_options(&mut self) {
        if self.peek() == "[" {
            let mut depth = 0;
            while !self.at_end() {
                let t = self.next();
                if t == "[" {
                    depth += 1;
                } else if t == "]" {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
            }
        }
    }

    fn parse_file(&mut self, defs: &mut Definitions) -> Vec<String> {
        let mut package = String::new();
        let mut imports = Vec::new();
        while !self.at_end() {
            match self.peek() {
                "package" => {
                    self.next();
                    package = self.next();
                    self.expect(";");
                }
                "import" => {
                    self.next();
                    if matches!(self.peek(), "public" | "weak") {
                        self.next();
                    }
                    imports.push(self.next().trim_matches('"').to_string());
                    self.expect(";");
                }
                "message" => self.parse_message(&package, defs),
                "enum" => {
                    self.next();
                    let name = self.next();
                    defs.enums.insert(qualify(&package, &name));
                    self.skip_statement();
                }
                "extend" => self.parse_extend(&package, defs),
                ";" => {
                    self.next();
                }
                _ => self.skip_statement(),
            }
        }
        imports
    }

    fn parse_extend(&mut self, scope: &str, defs: &mut Definitions) {
        self.expect("extend");
        let extendee = self.next();
        self.expect("{");
        while self.peek() != "}" && !self.at_end() {
            if let Some(field) = self.parse_field(None) {
                defs.extensions.push((extendee.clone(), scope.to_string(), field));
            }
        }
        self.expect("}");
    }

    fn parse_message(&mut self, scope: &str, defs: &mut Definitions) {
        self.expect("message");
        let name = self.next();
        let full = qualify(scope, &name);
        self.expect("{");
        let mut fields = Vec::new();
        while self.peek() != "}" && !self.at_end() {
            match self.peek() {
                "message" => self.parse_message(&full, defs),
                "enum" => {
                    self.next();
                    let enum_name = self.next();
                    defs.enums.insert(qualify(&full, &enum_name));
                    self.skip_statement();
                }
                "extend" => self.parse_extend(&full, defs),
                "oneof" => {
                    self.next();
                    let oneof = self.next();
                    self.expect("{");
                    while self.peek() != "}" && !self.at_end() {
                        if self.peek() == "option" {
                            self.skip_statement();
                            continue;
                        }
                        if let Some(field) = self.parse_field(Some(oneof.clone())) {
                            fields.push(field);
                        }
                    }
                    self.expect("}");
                }
                "option" | "reserved" | "extensions" => self.skip_statement(),
                ";" => {
                    self.next();
                }
                _ => {
                    if let Some(field) = self.parse_field(None) {
                        fields.push(field);
                    }
                }
            }
        }
        self.expect("}");
        defs.messages.insert(full.clone(), (full, fields));
    }

    fn parse_field(&mut self, oneof: Option<String>) -> Option<FieldDef> {
        if self.peek() == ";" {
            self.next();
            return None;
        }
        if matches!(self.peek(), "optional" | "required" | "repeated") {
            self.next();
        }
        let type_name = if self.peek() == "map" {
            self.next();
            self.expect("<");
            let _key = self.next();
            self.expect(",");
            let value = self.next();
            self.expect(">");
            value
        } else {
            self.next()
        };
        let name = self.next();
        self.expect("=");
        let token = self.next();
        let Ok(number) = token.parse::<u32>() else {
            self.fail(format!("field number expected, found `{token}`"));
            return None;
        };
        self.skip_field_options();
        self.expect(";");
        Some(FieldDef {
            name,
            number,
            type_name,
            oneof,
        })
    }
}

fn qualify(scope: &str, name: &str) -> String {
    if scope.is_empty() {
        name.to_string()
    } else {
        format!("{scope}.{name}")
    }
}

enum Resolved {
    Message(String),
    Leaf,
}

/// Resolve a field type from `scope` outward, as protobufjs does.
fn resolve(defs: &Definitions, type_name: &str, scope: &str) -> Resolved {
    if SCALARS.contains(&type_name) {
        return Resolved::Leaf;
    }
    let candidates: Vec<String> = if let Some(absolute) = type_name.strip_prefix('.') {
        vec![absolute.to_string()]
    } else {
        let mut out = Vec::new();
        let mut current = scope.to_string();
        loop {
            out.push(qualify(&current, type_name));
            match current.rfind('.') {
                Some(i) => current.truncate(i),
                None if !current.is_empty() => current.clear(),
                None => break,
            }
        }
        out
    };
    for candidate in candidates {
        if defs.messages.contains_key(&candidate) {
            return Resolved::Message(candidate);
        }
        if defs.enums.contains(&candidate) {
            return Resolved::Leaf;
        }
    }
    Resolved::Leaf
}
