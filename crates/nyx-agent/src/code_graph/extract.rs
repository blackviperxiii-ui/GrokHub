//! Tree-sitter extraction of symbols with ranges and typed references.

use std::sync::atomic::{AtomicUsize, Ordering};

use tree_sitter::{Node, Parser};

use super::walk;

/// How many files this process parsed. Tests use it to prove a no-op sync.
pub static PARSE_COUNT: AtomicUsize = AtomicUsize::new(0);

const MAX_SIG_CHARS: usize = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Rust,
    TypeScript,
    Tsx,
    JavaScript,
    Python,
    Go,
    Java,
    C,
    Cpp,
    CSharp,
    Ruby,
    Php,
    Bash,
}

impl Lang {
    pub fn from_path(path: &std::path::Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "rs" => Some(Self::Rust),
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            "js" | "jsx" | "mjs" | "cjs" => Some(Self::JavaScript),
            "py" | "pyi" => Some(Self::Python),
            "go" => Some(Self::Go),
            "java" => Some(Self::Java),
            "c" => Some(Self::C),
            "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" | "h" => Some(Self::Cpp),
            "cs" => Some(Self::CSharp),
            "rb" => Some(Self::Ruby),
            "php" => Some(Self::Php),
            "sh" | "bash" => Some(Self::Bash),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript => "typescript",
            Self::Tsx => "tsx",
            Self::JavaScript => "javascript",
            Self::Python => "python",
            Self::Go => "go",
            Self::Java => "java",
            Self::C => "c",
            Self::Cpp => "cpp",
            Self::CSharp => "csharp",
            Self::Ruby => "ruby",
            Self::Php => "php",
            Self::Bash => "bash",
        }
    }

    pub fn ts_language(self) -> tree_sitter::Language {
        match self {
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Self::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::Go => tree_sitter_go::LANGUAGE.into(),
            Self::Java => tree_sitter_java::LANGUAGE.into(),
            Self::C => tree_sitter_c::LANGUAGE.into(),
            Self::Cpp => tree_sitter_cpp::LANGUAGE.into(),
            Self::CSharp => tree_sitter_c_sharp::LANGUAGE.into(),
            Self::Ruby => tree_sitter_ruby::LANGUAGE.into(),
            Self::Php => tree_sitter_php::LANGUAGE_PHP.into(),
            Self::Bash => tree_sitter_bash::LANGUAGE.into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ExtractedSymbol {
    pub name: String,
    pub qualified: String,
    pub kind: String,
    pub signature: String,
    pub start_line: usize,
    pub end_line: usize,
    pub parent: Option<usize>,
    pub exported: bool,
    pub start_byte: usize,
    pub end_byte: usize,
    pub name_start: usize,
    pub name_end: usize,
}

#[derive(Debug, Clone)]
pub struct ExtractedEdge {
    pub src_symbol: Option<usize>,
    pub dst_name: String,
    pub kind: &'static str,
    pub line: usize,
    pub import_path: Option<String>,
    pub import_orig: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ExtractedFile {
    pub symbols: Vec<ExtractedSymbol>,
    pub edges: Vec<ExtractedEdge>,
}

pub fn parse_file(src: &str, lang: Lang) -> Option<ExtractedFile> {
    parse_file_quiet(src, lang)
}

pub fn parse_file_quiet(src: &str, lang: Lang) -> Option<ExtractedFile> {
    PARSE_COUNT.fetch_add(1, Ordering::SeqCst);
    let mut parser = Parser::new();
    parser.set_language(&lang.ts_language()).ok()?;
    let tree = parser.parse(src, None)?;
    let root = tree.root_node();
    let bytes = src.as_bytes();
    let mut symbols = Vec::new();
    let mut sites = Vec::new();
    walk::collect(root, lang, |node, parent, at| {
        if at.edge {
            sites.push((node, at.in_call, at.up));
        }
        if !at.def {
            return parent;
        }
        let Some(sym) = definition_under(node, bytes, lang, parent, Some(at.up)) else {
            return parent;
        };
        symbols.push(sym);
        Some(symbols.len() - 1)
    });
    if root.has_error() && symbols.is_empty() {
        return None;
    }
    fill_qualified(&mut symbols, lang);
    let mut edges = Vec::new();
    walk::with_symbols(&symbols, || {
        for (node, in_call, up) in sites {
            walk::set_in_call(in_call);
            edges_at(node, up[0], bytes, lang, &mut edges);
        }
    });
    contains_edges(&symbols, &mut edges);
    Some(ExtractedFile { symbols, edges })
}

type DefParts = (String, &'static str, bool, String, (usize, usize));

/// Every node kind the `*_def` functions below read. A kind added there
/// must be added here, or it is never visited.
pub(super) const DEF_KINDS: &[&str] = &[
    "abstract_class_declaration",
    "alias_declaration",
    "class",
    "class_declaration",
    "class_definition",
    "class_specifier",
    "const_item",
    "constructor_declaration",
    "enum_declaration",
    "enum_item",
    "enum_specifier",
    "export_statement",
    "field_definition",
    "file_scoped_namespace_declaration",
    "function_declaration",
    "function_definition",
    "function_item",
    "function_signature_item",
    "generator_function_declaration",
    "impl_item",
    "interface_declaration",
    "method",
    "method_declaration",
    "method_definition",
    "method_signature",
    "mod_item",
    "module",
    "namespace_declaration",
    "namespace_definition",
    "preproc_def",
    "preproc_function_def",
    "public_field_definition",
    "record_declaration",
    "singleton_method",
    "static_item",
    "struct_declaration",
    "struct_item",
    "struct_specifier",
    "trait_declaration",
    "trait_item",
    "type_alias_declaration",
    "type_definition",
    "type_item",
    "type_spec",
    "variable_declarator",
];

/// Every node kind the `*_edges` functions below read. A kind added there
/// must be added here, or it is never visited.
pub(super) const EDGE_KINDS: &[&str] = &[
    "base_class_clause",
    "base_clause",
    "base_list",
    "call",
    "call_expression",
    "class_definition",
    "class_heritage",
    "class_interface_clause",
    "command",
    "constant",
    "extends_clause",
    "extends_interfaces",
    "field_declaration",
    "field_identifier",
    "function_call_expression",
    "identifier",
    "impl_item",
    "implements_clause",
    "import_declaration",
    "import_from_statement",
    "import_spec",
    "import_statement",
    "invocation_expression",
    "macro_invocation",
    "member_call_expression",
    "method_invocation",
    "name",
    "namespace_use_declaration",
    "nullsafe_member_call_expression",
    "object_creation_expression",
    "preproc_include",
    "property_identifier",
    "scoped_call_expression",
    "super_interfaces",
    "superclass",
    "type_identifier",
    "use_declaration",
    "using_directive",
];

/// Visit, in source order, each definition under `root` and each
/// identifier node, which comes with `None`.
pub(crate) fn visit_names<'a>(
    root: Node<'a>,
    bytes: &[u8],
    lang: Lang,
    mut visit: impl FnMut(Node<'a>, Option<ExtractedSymbol>),
) {
    walk::collect(root, lang, |node, (), at| {
        if at.def
            && let Some(sym) = definition_under(node, bytes, lang, None, Some(at.up))
        {
            visit(node, Some(sym));
        }
        if at.name {
            visit(node, None);
        }
    });
}

fn definition_under<'a>(
    node: Node<'a>,
    bytes: &[u8],
    lang: Lang,
    parent: Option<usize>,
    up: Option<walk::Up<'a>>,
) -> Option<ExtractedSymbol> {
    let (name, kind, exported, signature, (name_start, name_end)) = match lang {
        Lang::Rust => rust_def(node, bytes)?,
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => {
            js_def(node, up.unwrap_or_else(|| walk::up_from(node)), bytes)?
        }
        Lang::Python => py_def(node, bytes)?,
        Lang::Go => go_def(node, bytes)?,
        Lang::Java => java_def(node, bytes)?,
        Lang::C | Lang::Cpp => c_cpp_def(node, bytes)?,
        Lang::CSharp => csharp_def(node, bytes)?,
        Lang::Ruby => ruby_def(node, bytes)?,
        Lang::Php => php_def(node, bytes)?,
        Lang::Bash => bash_def(node, bytes)?,
    };
    Some(ExtractedSymbol {
        name,
        qualified: String::new(),
        kind: kind.into(),
        signature,
        start_line: node.start_position().row + 1,
        end_line: node.end_position().row + 1,
        parent,
        exported,
        start_byte: node.start_byte(),
        end_byte: node.end_byte(),
        name_start,
        name_end,
    })
}

fn name_span(node: Node<'_>) -> (usize, usize) {
    node.child_by_field_name("name")
        .map(|n| (n.start_byte(), n.end_byte()))
        .unwrap_or((node.start_byte(), node.start_byte()))
}

fn rust_def(node: Node<'_>, bytes: &[u8]) -> Option<DefParts> {
    let kind = match node.kind() {
        "function_item" => {
            if has_ancestor(node, "impl_item") || has_ancestor(node, "trait_item") {
                "method"
            } else {
                "function"
            }
        }
        "function_signature_item" => "method",
        "struct_item" => "struct",
        "enum_item" => "enum",
        "trait_item" => "trait",
        "impl_item" => "impl",
        "type_item" => "type",
        "const_item" | "static_item" => "const",
        "mod_item" => "module",
        _ => return None,
    };
    let name = if kind == "impl" {
        let ty = field_text(node, "type", bytes).unwrap_or_else(|| "impl".into());
        if let Some(tr) = field_text(node, "trait", bytes) {
            format!("{tr} for {ty}")
        } else {
            ty
        }
    } else {
        field_text(node, "name", bytes)?
    };
    if name.is_empty() {
        return None;
    }
    let exported = has_child_kind(node, "visibility_modifier");
    Some((
        name,
        kind,
        exported,
        signature_before_body(node, bytes, &["{", ";"]),
        name_span(node),
    ))
}

fn unwrap_js_expr<'a>(mut node: Node<'a>) -> Node<'a> {
    loop {
        match node.kind() {
            "parenthesized_expression" => {
                if let Some(inner) = node.named_child(0) {
                    node = inner;
                    continue;
                }
            }
            "as_expression" | "satisfies_expression" | "type_assertion" => {
                if let Some(inner) = node
                    .child_by_field_name("expression")
                    .or_else(|| node.named_child(0))
                {
                    node = inner;
                    continue;
                }
            }
            _ => {}
        }
        return node;
    }
}

fn is_js_fn_expr(node: Node<'_>) -> bool {
    matches!(
        unwrap_js_expr(node).kind(),
        "arrow_function" | "function_expression" | "function" | "generator_function"
    )
}

fn js_def<'a>(node: Node<'a>, up: walk::Up<'a>, bytes: &[u8]) -> Option<DefParts> {
    match node.kind() {
        "function_declaration"
        | "generator_function_declaration"
        | "method_definition"
        | "method_signature"
        | "class_declaration"
        | "abstract_class_declaration"
        | "interface_declaration"
        | "type_alias_declaration"
        | "enum_declaration" => {
            let kind = match node.kind() {
                "function_declaration" | "generator_function_declaration" => "function",
                "method_definition" | "method_signature" => "method",
                "class_declaration" | "abstract_class_declaration" => "class",
                "interface_declaration" => "interface",
                "type_alias_declaration" => "type",
                "enum_declaration" => "enum",
                _ => return None,
            };
            let name = field_text(node, "name", bytes)?;
            if name.is_empty() {
                return None;
            }
            let exported = up[0].is_some_and(|p| p.kind() == "export_statement");
            Some((
                name,
                kind,
                exported,
                signature_before_body(node, bytes, &["{", ";"]),
                name_span(node),
            ))
        }
        "variable_declarator" => {
            let name_node = node.child_by_field_name("name")?;
            if name_node.kind() != "identifier" {
                return None;
            }
            let name = name_node.utf8_text(bytes).ok()?.trim().to_string();
            if name.is_empty() {
                return None;
            }
            let decl = up[0]?;
            if !matches!(decl.kind(), "lexical_declaration" | "variable_declaration") {
                return None;
            }
            let export_stmt = up[1].filter(|p| p.kind() == "export_statement");
            let exported = export_stmt.is_some();
            let value = node.child_by_field_name("value");
            let is_fn = value.is_some_and(is_js_fn_expr);
            if !is_fn && !exported {
                return None;
            }
            let kind = if is_fn { "function" } else { "const" };
            let single_declarator = (0..decl.named_child_count())
                .filter_map(|i| decl.named_child(i as u32))
                .filter(|c| c.kind() == "variable_declarator")
                .count()
                == 1;
            let sig_node = if single_declarator {
                export_stmt.unwrap_or(decl)
            } else {
                node
            };
            Some((
                name,
                kind,
                exported,
                signature_before_body(sig_node, bytes, &["{", ";"]),
                (name_node.start_byte(), name_node.end_byte()),
            ))
        }
        "public_field_definition" | "field_definition" => {
            let value = node.child_by_field_name("value")?;
            if !is_js_fn_expr(value) {
                return None;
            }
            let name_node = node
                .child_by_field_name("name")
                .or_else(|| node.child_by_field_name("property"))?;
            let name = name_node.utf8_text(bytes).ok()?.trim().to_string();
            if name.is_empty() {
                return None;
            }
            let private = has_child_text(
                node,
                "accessibility_modifier",
                &["private", "protected"],
                bytes,
            );
            Some((
                name,
                "method",
                !private,
                signature_before_body(node, bytes, &["{", ";"]),
                (name_node.start_byte(), name_node.end_byte()),
            ))
        }
        "export_statement" => {
            let default_tok = find_child_kind(node, "default")?;
            let target = node
                .child_by_field_name("declaration")
                .or_else(|| node.child_by_field_name("value"))
                .or_else(|| {
                    (0..node.named_child_count())
                        .filter_map(|i| node.named_child(i as u32))
                        .find(|c| c.kind() != "decorator")
                })?;
            // Named `export default function Foo()` / `export default class Foo`
            // are already emitted by the child declaration node.
            if matches!(
                target.kind(),
                "function_declaration"
                    | "generator_function_declaration"
                    | "class_declaration"
                    | "abstract_class_declaration"
            ) && field_text(target, "name", bytes).is_some()
            {
                return None;
            }
            let inner = unwrap_js_expr(target);
            let kind = match inner.kind() {
                "arrow_function"
                | "function_expression"
                | "function"
                | "generator_function"
                | "function_declaration"
                | "generator_function_declaration" => "function",
                "class" | "class_declaration" | "abstract_class_declaration" => "class",
                _ => "const",
            };
            Some((
                "default".to_string(),
                kind,
                true,
                signature_before_body(node, bytes, &["{", ";"]),
                (default_tok.start_byte(), default_tok.end_byte()),
            ))
        }
        _ => None,
    }
}

fn py_def(node: Node<'_>, bytes: &[u8]) -> Option<DefParts> {
    let kind = match node.kind() {
        "function_definition" => {
            if has_ancestor(node, "class_definition") {
                "method"
            } else {
                "function"
            }
        }
        "class_definition" => "class",
        _ => return None,
    };
    let name = field_text(node, "name", bytes)?;
    if name.is_empty() {
        return None;
    }
    let exported = !name.starts_with('_');
    let sig = signature_before_body(node, bytes, &[":\n", ":\r\n"]);
    Some((
        name,
        kind,
        exported,
        sig.trim_end_matches(':').trim().into(),
        name_span(node),
    ))
}

fn go_def(node: Node<'_>, bytes: &[u8]) -> Option<DefParts> {
    match node.kind() {
        "function_declaration" => {
            let name = field_text(node, "name", bytes)?;
            if name.is_empty() {
                return None;
            }
            let exported = name.chars().next().is_some_and(|c| c.is_ascii_uppercase());
            Some((
                name,
                "function",
                exported,
                signature_before_body(node, bytes, &["{"]),
                name_span(node),
            ))
        }
        "method_declaration" => {
            let name = field_text(node, "name", bytes)?;
            if name.is_empty() {
                return None;
            }
            let exported = name.chars().next().is_some_and(|c| c.is_ascii_uppercase());
            Some((
                name,
                "method",
                exported,
                signature_before_body(node, bytes, &["{"]),
                name_span(node),
            ))
        }
        "type_spec" => {
            let name = field_text(node, "name", bytes)?;
            if name.is_empty() {
                return None;
            }
            let kind = match node.child_by_field_name("type").map(|n| n.kind()) {
                Some("struct_type") => "struct",
                Some("interface_type") => "interface",
                _ => "type",
            };
            let exported = name.chars().next().is_some_and(|c| c.is_ascii_uppercase());
            Some((
                name,
                kind,
                exported,
                format!("type {}", signature_before_body(node, bytes, &["{"])),
                name_span(node),
            ))
        }
        _ => None,
    }
}

fn java_def(node: Node<'_>, bytes: &[u8]) -> Option<DefParts> {
    let kind = match node.kind() {
        "class_declaration" | "record_declaration" => "class",
        "interface_declaration" => "interface",
        "enum_declaration" => "enum",
        "method_declaration" | "constructor_declaration" => "method",
        _ => return None,
    };
    let name = field_text(node, "name", bytes)?;
    if name.is_empty() {
        return None;
    }
    let exported = has_child_text(node, "modifiers", &["public"], bytes);
    Some((
        name,
        kind,
        exported,
        signature_before_body(node, bytes, &["{", ";"]),
        name_span(node),
    ))
}

fn c_declarator_name<'a>(mut node: Node<'a>) -> Option<Node<'a>> {
    loop {
        match node.kind() {
            "identifier" | "field_identifier" | "type_identifier" | "destructor_name" => {
                return Some(node);
            }
            "qualified_identifier" => {
                if let Some(name) = node.child_by_field_name("name") {
                    node = name;
                    continue;
                }
                return None;
            }
            "function_declarator"
            | "pointer_declarator"
            | "reference_declarator"
            | "parenthesized_declarator"
            | "array_declarator" => {
                if let Some(inner) = node.child_by_field_name("declarator") {
                    node = inner;
                    continue;
                }
                if let Some(inner) = node.named_child(0) {
                    node = inner;
                    continue;
                }
                return None;
            }
            _ => {
                if let Some(inner) = node.child_by_field_name("declarator") {
                    node = inner;
                    continue;
                }
                return None;
            }
        }
    }
}

fn c_cpp_def(node: Node<'_>, bytes: &[u8]) -> Option<DefParts> {
    match node.kind() {
        "function_definition" => {
            let decl = node.child_by_field_name("declarator")?;
            let name_node = c_declarator_name(decl)?;
            let name = name_node.utf8_text(bytes).ok()?.trim().to_string();
            if name.is_empty() {
                return None;
            }
            let kind = if has_ancestor(node, "class_specifier")
                || has_ancestor(node, "struct_specifier")
            {
                "method"
            } else {
                "function"
            };
            let is_static = has_child_text(node, "storage_class_specifier", &["static"], bytes);
            Some((
                name,
                kind,
                !is_static,
                signature_before_body(node, bytes, &["{", ";"]),
                (name_node.start_byte(), name_node.end_byte()),
            ))
        }
        "struct_specifier" | "class_specifier" | "enum_specifier" => {
            node.child_by_field_name("body")?;
            let name_node = node.child_by_field_name("name")?;
            let name = name_node.utf8_text(bytes).ok()?.trim().to_string();
            if name.is_empty() {
                return None;
            }
            let kind = match node.kind() {
                "struct_specifier" => "struct",
                "class_specifier" => "class",
                _ => "enum",
            };
            Some((
                name,
                kind,
                true,
                signature_before_body(node, bytes, &["{", ";"]),
                (name_node.start_byte(), name_node.end_byte()),
            ))
        }
        "namespace_definition" => {
            let name_node = node.child_by_field_name("name")?;
            let name = name_node.utf8_text(bytes).ok()?.trim().to_string();
            if name.is_empty() {
                return None;
            }
            Some((
                name,
                "module",
                true,
                signature_before_body(node, bytes, &["{"]),
                (name_node.start_byte(), name_node.end_byte()),
            ))
        }
        "type_definition" => {
            let decl = node.child_by_field_name("declarator")?;
            let name_node = c_declarator_name(decl)?;
            let name = name_node.utf8_text(bytes).ok()?.trim().to_string();
            if name.is_empty() {
                return None;
            }
            Some((
                name,
                "type",
                true,
                signature_before_body(node, bytes, &["{", ";"]),
                (name_node.start_byte(), name_node.end_byte()),
            ))
        }
        "alias_declaration" => {
            let name_node = node.child_by_field_name("name")?;
            let name = name_node.utf8_text(bytes).ok()?.trim().to_string();
            if name.is_empty() {
                return None;
            }
            Some((
                name,
                "type",
                true,
                signature_before_body(node, bytes, &[";"]),
                (name_node.start_byte(), name_node.end_byte()),
            ))
        }
        "preproc_function_def" | "preproc_def" => {
            let name_node = node.child_by_field_name("name")?;
            let name = name_node.utf8_text(bytes).ok()?.trim().to_string();
            if name.is_empty() {
                return None;
            }
            let kind = if node.kind() == "preproc_function_def" {
                "function"
            } else {
                "const"
            };
            Some((
                name,
                kind,
                true,
                signature_before_body(node, bytes, &["\n", "\r\n"]),
                (name_node.start_byte(), name_node.end_byte()),
            ))
        }
        _ => None,
    }
}

fn csharp_def(node: Node<'_>, bytes: &[u8]) -> Option<DefParts> {
    let kind = match node.kind() {
        "class_declaration" | "record_declaration" => "class",
        "struct_declaration" => "struct",
        "interface_declaration" => "interface",
        "enum_declaration" => "enum",
        "method_declaration" | "constructor_declaration" => "method",
        "namespace_declaration" | "file_scoped_namespace_declaration" => "module",
        _ => return None,
    };
    let name = field_text(node, "name", bytes)?;
    if name.is_empty() {
        return None;
    }
    let exported = has_child_text(node, "modifier", &["public"], bytes) || kind == "module";
    Some((
        name,
        kind,
        exported,
        signature_before_body(node, bytes, &["{", ";", "=>"]),
        name_span(node),
    ))
}

fn ruby_def(node: Node<'_>, bytes: &[u8]) -> Option<DefParts> {
    let kind = match node.kind() {
        "method" => {
            if has_ancestor(node, "class") || has_ancestor(node, "module") {
                "method"
            } else {
                "function"
            }
        }
        "singleton_method" => "method",
        "class" => "class",
        "module" => "module",
        _ => return None,
    };
    let name_node = node.child_by_field_name("name")?;
    let name = name_node.utf8_text(bytes).ok()?.trim().to_string();
    if name.is_empty() {
        return None;
    }
    let exported = !name.starts_with('_');
    Some((
        name,
        kind,
        exported,
        signature_before_body(node, bytes, &["\n", "\r\n", ";"]),
        (name_node.start_byte(), name_node.end_byte()),
    ))
}

fn php_def(node: Node<'_>, bytes: &[u8]) -> Option<DefParts> {
    let kind = match node.kind() {
        "function_definition" => "function",
        "method_declaration" => "method",
        "class_declaration" => "class",
        "interface_declaration" => "interface",
        "trait_declaration" => "trait",
        "enum_declaration" => "enum",
        _ => return None,
    };
    let name = field_text(node, "name", bytes)?;
    if name.is_empty() {
        return None;
    }
    let private = has_child_text(
        node,
        "visibility_modifier",
        &["private", "protected"],
        bytes,
    );
    Some((
        name,
        kind,
        !private,
        signature_before_body(node, bytes, &["{", ";"]),
        name_span(node),
    ))
}

fn bash_def(node: Node<'_>, bytes: &[u8]) -> Option<DefParts> {
    if node.kind() != "function_definition" {
        return None;
    }
    let name = field_text(node, "name", bytes)?;
    if name.is_empty() {
        return None;
    }
    Some((
        name,
        "function",
        true,
        signature_before_body(node, bytes, &["{", "\n", "\r\n"]),
        name_span(node),
    ))
}

fn fill_qualified(symbols: &mut [ExtractedSymbol], lang: Lang) {
    let sep = match lang {
        Lang::Rust | Lang::Cpp | Lang::Ruby => "::",
        Lang::Php => "\\",
        Lang::Python
        | Lang::Go
        | Lang::TypeScript
        | Lang::Tsx
        | Lang::JavaScript
        | Lang::Java
        | Lang::C
        | Lang::CSharp
        | Lang::Bash => ".",
    };
    let snapshot: Vec<(Option<usize>, String, String)> = symbols
        .iter()
        .map(|s| (s.parent, s.name.clone(), s.kind.clone()))
        .collect();
    for i in 0..symbols.len() {
        let mut parts = vec![snapshot[i].1.clone()];
        let mut parent = snapshot[i].0;
        while let Some(p) = parent {
            if snapshot[p].2 != "impl" {
                parts.push(snapshot[p].1.clone());
            } else {
                // Keep the type name from `Trait for Type` / type.
                let impl_name = snapshot[p].1.clone();
                let ty = impl_name
                    .rsplit(" for ")
                    .next()
                    .unwrap_or(&impl_name)
                    .to_string();
                parts.push(ty);
            }
            parent = snapshot[p].0;
        }
        parts.reverse();
        symbols[i].qualified = parts.join(sep);
    }
}

fn edges_at<'a>(
    node: Node<'a>,
    up: Option<Node<'a>>,
    bytes: &[u8],
    lang: Lang,
    edges: &mut Vec<ExtractedEdge>,
) {
    match lang {
        Lang::Rust => rust_edges(node, bytes, edges),
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => js_edges(node, bytes, edges),
        Lang::Python => py_edges(node, bytes, edges),
        Lang::Go => go_edges(node, bytes, edges),
        Lang::Java => java_edges(node, bytes, edges),
        Lang::C | Lang::Cpp => c_cpp_edges(node, bytes, edges),
        Lang::CSharp => csharp_edges(node, bytes, edges),
        Lang::Ruby => ruby_edges(node, up, bytes, edges),
        Lang::Php => php_edges(node, bytes, edges),
        Lang::Bash => bash_edges(node, bytes, edges),
    }
}

fn rust_edges(node: Node<'_>, bytes: &[u8], edges: &mut Vec<ExtractedEdge>) {
    let line = node.start_position().row + 1;
    let src = walk::enclosing(node.start_byte());
    match node.kind() {
        "call_expression" => {
            if let Some(func) = node.child_by_field_name("function")
                && let Some(name) = last_ident(func, bytes)
            {
                edges.push(edge(src, name, "calls", line, None));
            }
        }
        "macro_invocation" => {
            if let Some(mac) = node.child_by_field_name("macro")
                && let Some(name) = last_ident(mac, bytes)
            {
                edges.push(edge(src, name, "calls", line, None));
            }
        }
        "use_declaration" => {
            let path = node.utf8_text(bytes).unwrap_or("").to_string();
            for (local, orig) in import_bindings(node, bytes) {
                edges.push(import_edge(src, local, orig, line, Some(path.clone())));
            }
        }
        "impl_item" => {
            if let Some(tr) = field_text(node, "trait", bytes) {
                let trait_name = tr.rsplit("::").next().unwrap_or(&tr).to_string();
                edges.push(edge(src, trait_name, "extends", line, None));
            }
        }
        "type_identifier" | "identifier" | "field_identifier" => {
            if let Ok(text) = node.utf8_text(bytes) {
                let name = text.trim();
                if !walk::in_call()
                    && !name.is_empty()
                    && !is_noise(name)
                    && !walk::is_def_name(node.start_byte(), node.end_byte())
                {
                    edges.push(edge(src, name.to_string(), "references", line, None));
                }
            }
        }
        _ => {}
    }
}

fn js_edges(node: Node<'_>, bytes: &[u8], edges: &mut Vec<ExtractedEdge>) {
    let line = node.start_position().row + 1;
    let src = walk::enclosing(node.start_byte());
    match node.kind() {
        "call_expression" => {
            if let Some(func) = node.child_by_field_name("function")
                && let Some(name) = last_ident(func, bytes)
            {
                edges.push(edge(src, name, "calls", line, None));
            }
        }
        "import_statement" => {
            let path = import_source(node, bytes);
            for (local, orig) in import_bindings(node, bytes) {
                edges.push(import_edge(src, local, orig, line, path.clone()));
            }
        }
        "extends_clause" | "class_heritage" | "implements_clause" => {
            collect_heritage_names(node, bytes, src, line, edges);
        }
        "identifier" | "type_identifier" | "property_identifier" => {
            if let Ok(text) = node.utf8_text(bytes) {
                let name = text.trim();
                if !walk::in_call()
                    && !name.is_empty()
                    && !is_noise(name)
                    && !walk::is_def_name(node.start_byte(), node.end_byte())
                {
                    edges.push(edge(src, name.to_string(), "references", line, None));
                }
            }
        }
        _ => {}
    }
}

fn py_edges(node: Node<'_>, bytes: &[u8], edges: &mut Vec<ExtractedEdge>) {
    let line = node.start_position().row + 1;
    let src = walk::enclosing(node.start_byte());
    match node.kind() {
        "call" => {
            if let Some(func) = node.child_by_field_name("function")
                && let Some(name) = last_ident(func, bytes)
            {
                edges.push(edge(src, name, "calls", line, None));
            }
        }
        "import_statement" | "import_from_statement" => {
            let path = node.utf8_text(bytes).unwrap_or("").to_string();
            for (local, orig) in import_bindings(node, bytes) {
                edges.push(import_edge(src, local, orig, line, Some(path.clone())));
            }
        }
        "class_definition" => {
            if let Some(supers) = node.child_by_field_name("superclasses") {
                let mut i = 0;
                while let Some(child) = supers.named_child(i) {
                    if let Some(name) = last_ident(child, bytes) {
                        edges.push(edge(src, name, "extends", line, None));
                    }
                    i += 1;
                }
            }
        }
        "identifier" => {
            if let Ok(text) = node.utf8_text(bytes) {
                let name = text.trim();
                if !walk::in_call()
                    && !name.is_empty()
                    && !is_noise(name)
                    && !walk::is_def_name(node.start_byte(), node.end_byte())
                {
                    edges.push(edge(src, name.to_string(), "references", line, None));
                }
            }
        }
        _ => {}
    }
}

fn go_edges(node: Node<'_>, bytes: &[u8], edges: &mut Vec<ExtractedEdge>) {
    let line = node.start_position().row + 1;
    let src = walk::enclosing(node.start_byte());
    match node.kind() {
        "call_expression" => {
            if let Some(func) = node.child_by_field_name("function")
                && let Some(name) = last_ident(func, bytes)
            {
                edges.push(edge(src, name, "calls", line, None));
            }
        }
        "import_spec" => {
            let path = node.utf8_text(bytes).unwrap_or("").to_string();
            if let Some(name) = field_text(node, "name", bytes).or_else(|| {
                field_text(node, "path", bytes).map(|p| {
                    p.trim_matches('"')
                        .rsplit('/')
                        .next()
                        .unwrap_or(&p)
                        .to_string()
                })
            }) {
                edges.push(import_edge(src, name.clone(), name, line, Some(path)));
            }
        }
        "field_declaration" => {
            // Embedded field: a type with no field name.
            if node.child_by_field_name("name").is_none()
                && let Some(ty) = node.child_by_field_name("type")
                && let Some(name) = last_ident(ty, bytes)
            {
                edges.push(edge(src, name, "extends", line, None));
            }
        }
        "type_identifier" | "identifier" | "field_identifier" => {
            if let Ok(text) = node.utf8_text(bytes) {
                let name = text.trim();
                if !walk::in_call()
                    && !name.is_empty()
                    && !is_noise(name)
                    && !walk::is_def_name(node.start_byte(), node.end_byte())
                {
                    edges.push(edge(src, name.to_string(), "references", line, None));
                }
            }
        }
        _ => {}
    }
}

fn java_edges(node: Node<'_>, bytes: &[u8], edges: &mut Vec<ExtractedEdge>) {
    let line = node.start_position().row + 1;
    let src = walk::enclosing(node.start_byte());
    match node.kind() {
        "method_invocation" => {
            if let Some(name) = field_text(node, "name", bytes) {
                edges.push(edge(src, name, "calls", line, None));
            }
        }
        "object_creation_expression" => {
            if let Some(ty) = node.child_by_field_name("type")
                && let Some(name) = last_ident(ty, bytes)
            {
                edges.push(edge(src, name, "calls", line, None));
            }
        }
        "import_declaration" => {
            let path = node
                .utf8_text(bytes)
                .unwrap_or("")
                .trim()
                .trim_start_matches("import ")
                .trim_start_matches("static ")
                .trim_end_matches(';')
                .trim()
                .to_string();
            if let Some(name) = path
                .rsplit('.')
                .next()
                .filter(|s| !s.is_empty() && *s != "*")
            {
                edges.push(import_edge(src, name.into(), name.into(), line, Some(path)));
            }
        }
        "superclass" | "super_interfaces" | "extends_interfaces" => {
            collect_heritage_names(node, bytes, src, line, edges);
        }
        "identifier" | "type_identifier" => {
            if let Ok(text) = node.utf8_text(bytes) {
                let name = text.trim();
                if !walk::in_call()
                    && !name.is_empty()
                    && !is_noise(name)
                    && !walk::is_def_name(node.start_byte(), node.end_byte())
                {
                    edges.push(edge(src, name.to_string(), "references", line, None));
                }
            }
        }
        _ => {}
    }
}

fn c_cpp_edges(node: Node<'_>, bytes: &[u8], edges: &mut Vec<ExtractedEdge>) {
    let line = node.start_position().row + 1;
    let src = walk::enclosing(node.start_byte());
    match node.kind() {
        "call_expression" => {
            if let Some(func) = node.child_by_field_name("function")
                && let Some(name) = last_ident(func, bytes)
            {
                edges.push(edge(src, name, "calls", line, None));
            }
        }
        "preproc_include" => {
            if let Some(raw) = field_text(node, "path", bytes) {
                let path = raw
                    .trim_matches(|c| matches!(c, '"' | '<' | '>'))
                    .to_string();
                let stem = std::path::Path::new(&path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&path)
                    .to_string();
                if !stem.is_empty() {
                    edges.push(import_edge(src, stem.clone(), stem, line, Some(path)));
                }
            }
        }
        "base_class_clause" => {
            collect_heritage_names(node, bytes, src, line, edges);
        }
        "identifier" | "type_identifier" | "field_identifier" => {
            if let Ok(text) = node.utf8_text(bytes) {
                let name = text.trim();
                if !walk::in_call()
                    && !name.is_empty()
                    && !is_noise(name)
                    && !walk::is_def_name(node.start_byte(), node.end_byte())
                {
                    edges.push(edge(src, name.to_string(), "references", line, None));
                }
            }
        }
        _ => {}
    }
}

fn csharp_edges(node: Node<'_>, bytes: &[u8], edges: &mut Vec<ExtractedEdge>) {
    let line = node.start_position().row + 1;
    let src = walk::enclosing(node.start_byte());
    match node.kind() {
        "invocation_expression" => {
            if let Some(func) = node.child_by_field_name("function")
                && let Some(name) = last_ident(func, bytes)
            {
                edges.push(edge(src, name, "calls", line, None));
            }
        }
        "using_directive" => {
            let path = node
                .utf8_text(bytes)
                .unwrap_or("")
                .trim()
                .trim_start_matches("using ")
                .trim_end_matches(';')
                .trim()
                .to_string();
            if let Some(name) = path.rsplit('.').next().filter(|s| !s.is_empty()) {
                edges.push(import_edge(src, name.into(), name.into(), line, Some(path)));
            }
        }
        "base_list" => {
            collect_heritage_names(node, bytes, src, line, edges);
        }
        "identifier" => {
            if let Ok(text) = node.utf8_text(bytes) {
                let name = text.trim();
                if !walk::in_call()
                    && !name.is_empty()
                    && !is_noise(name)
                    && !walk::is_def_name(node.start_byte(), node.end_byte())
                {
                    edges.push(edge(src, name.to_string(), "references", line, None));
                }
            }
        }
        _ => {}
    }
}

fn ruby_edges<'a>(
    node: Node<'a>,
    up: Option<Node<'a>>,
    bytes: &[u8],
    edges: &mut Vec<ExtractedEdge>,
) {
    let line = node.start_position().row + 1;
    let src = walk::enclosing(node.start_byte());
    match node.kind() {
        "call" => {
            if let Some(name) = field_text(node, "method", bytes) {
                if matches!(name.as_str(), "require" | "require_relative") {
                    if let Some(args) = node.child_by_field_name("arguments")
                        && let Ok(text) = args.utf8_text(bytes)
                    {
                        let cleaned = text
                            .trim()
                            .trim_matches(|c| matches!(c, '(' | ')' | '"' | '\''));
                        let stem = cleaned.rsplit('/').next().unwrap_or(cleaned);
                        if !stem.is_empty() {
                            edges.push(import_edge(
                                src,
                                stem.into(),
                                stem.into(),
                                line,
                                Some(cleaned.into()),
                            ));
                        }
                    }
                } else {
                    edges.push(edge(src, name, "calls", line, None));
                }
            }
        }
        "superclass" => {
            collect_heritage_names(node, bytes, src, line, edges);
        }
        "identifier" => {
            if let Ok(text) = node.utf8_text(bytes) {
                let name = text.trim();
                if !walk::in_call()
                    && !name.is_empty()
                    && !is_noise(name)
                    && !walk::is_def_name(node.start_byte(), node.end_byte())
                {
                    // In Ruby, a bare identifier statement inside a body is a 0-arg call.
                    if up.is_some_and(|p| {
                        matches!(p.kind(), "body_statement" | "program" | "then" | "else")
                    }) {
                        edges.push(edge(src, name.to_string(), "calls", line, None));
                    } else {
                        edges.push(edge(src, name.to_string(), "references", line, None));
                    }
                }
            }
        }
        "constant" => {
            if let Ok(text) = node.utf8_text(bytes) {
                let name = text.trim();
                if !walk::in_call()
                    && !name.is_empty()
                    && !is_noise(name)
                    && !walk::is_def_name(node.start_byte(), node.end_byte())
                {
                    edges.push(edge(src, name.to_string(), "references", line, None));
                }
            }
        }
        _ => {}
    }
}

fn php_edges(node: Node<'_>, bytes: &[u8], edges: &mut Vec<ExtractedEdge>) {
    let line = node.start_position().row + 1;
    let src = walk::enclosing(node.start_byte());
    match node.kind() {
        "function_call_expression" => {
            if let Some(func) = node.child_by_field_name("function")
                && let Some(name) = last_ident(func, bytes)
            {
                edges.push(edge(src, name, "calls", line, None));
            }
        }
        "member_call_expression" | "nullsafe_member_call_expression" | "scoped_call_expression" => {
            if let Some(name_node) = node.child_by_field_name("name")
                && let Some(name) = last_ident(name_node, bytes)
            {
                edges.push(edge(src, name, "calls", line, None));
            }
        }
        "namespace_use_declaration" => {
            let path = node.utf8_text(bytes).unwrap_or("").to_string();
            for (local, orig) in import_bindings(node, bytes) {
                edges.push(import_edge(src, local, orig, line, Some(path.clone())));
            }
        }
        "base_clause" | "class_interface_clause" => {
            collect_heritage_names(node, bytes, src, line, edges);
        }
        "name" => {
            if let Ok(text) = node.utf8_text(bytes) {
                let name = text.trim();
                if !walk::in_call()
                    && !name.is_empty()
                    && !is_noise(name)
                    && !walk::is_def_name(node.start_byte(), node.end_byte())
                {
                    edges.push(edge(src, name.to_string(), "references", line, None));
                }
            }
        }
        _ => {}
    }
}

fn bash_edges(node: Node<'_>, bytes: &[u8], edges: &mut Vec<ExtractedEdge>) {
    if node.kind() != "command" {
        return;
    }
    let line = node.start_position().row + 1;
    let src = walk::enclosing(node.start_byte());
    let Some(name) = field_text(node, "name", bytes) else {
        return;
    };
    if matches!(name.as_str(), "source" | ".") {
        if let Some(arg) = node.child_by_field_name("argument")
            && let Ok(text) = arg.utf8_text(bytes)
        {
            let path = text.trim().trim_matches(|c| matches!(c, '"' | '\''));
            let stem = std::path::Path::new(path)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(path);
            if !stem.is_empty() {
                edges.push(import_edge(
                    src,
                    stem.into(),
                    stem.into(),
                    line,
                    Some(path.into()),
                ));
            }
        }
        return;
    }
    if !matches!(
        name.as_str(),
        "echo"
            | "printf"
            | "cd"
            | "pwd"
            | "set"
            | "export"
            | "local"
            | "unset"
            | "return"
            | "exit"
            | "shift"
            | "true"
            | "false"
            | "test"
            | "["
            | "[["
    ) {
        edges.push(edge(src, name, "calls", line, None));
    }
}

fn contains_edges(symbols: &[ExtractedSymbol], edges: &mut Vec<ExtractedEdge>) {
    for (i, sym) in symbols.iter().enumerate() {
        if let Some(parent) = sym.parent {
            edges.push(ExtractedEdge {
                src_symbol: Some(parent),
                dst_name: sym.name.clone(),
                kind: "contains",
                line: sym.start_line,
                import_path: None,
                import_orig: None,
            });
            let _ = i;
        } else {
            edges.push(ExtractedEdge {
                src_symbol: None,
                dst_name: sym.name.clone(),
                kind: "contains",
                line: sym.start_line,
                import_path: None,
                import_orig: None,
            });
        }
    }
}

fn collect_heritage_names(
    node: Node<'_>,
    bytes: &[u8],
    src: Option<usize>,
    line: usize,
    edges: &mut Vec<ExtractedEdge>,
) {
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        if matches!(
            n.kind(),
            "identifier" | "type_identifier" | "nested_identifier" | "constant" | "name"
        ) && let Some(name) = last_ident(n, bytes)
            && !matches!(
                name.as_str(),
                "extends" | "implements" | "public" | "private" | "protected" | "virtual"
            )
        {
            edges.push(edge(src, name, "extends", line, None));
        }
        let mut i = 0;
        while let Some(c) = n.child(i) {
            stack.push(c);
            i += 1;
        }
    }
}

fn import_bindings(node: Node<'_>, bytes: &[u8]) -> Vec<(String, String)> {
    let mut aliases = Vec::new();
    collect_aliases(node, bytes, &mut aliases);
    let mut bindings = aliases.clone();
    for name in imported_names(node, bytes) {
        if !bindings
            .iter()
            .any(|(local, orig)| local == &name || orig == &name)
        {
            bindings.push((name.clone(), name));
        }
    }
    bindings.sort();
    bindings.dedup();
    bindings
}

fn collect_aliases(node: Node<'_>, bytes: &[u8], out: &mut Vec<(String, String)>) {
    match node.kind() {
        "import_specifier" | "aliased_import" | "use_as_clause" => {
            let orig = field_text(node, "name", bytes)
                .or_else(|| first_ident(node, bytes))
                .unwrap_or_default();
            let local = field_text(node, "alias", bytes).unwrap_or_else(|| orig.clone());
            if !orig.is_empty() && !local.is_empty() {
                out.push((local, orig));
            }
        }
        _ => {}
    }
    let mut i = 0;
    while let Some(child) = node.child(i) {
        collect_aliases(child, bytes, out);
        i += 1;
    }
}

fn first_ident(node: Node<'_>, bytes: &[u8]) -> Option<String> {
    if matches!(
        node.kind(),
        "identifier" | "type_identifier" | "field_identifier" | "property_identifier" | "name"
    ) {
        return node
            .utf8_text(bytes)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
    }
    let mut i = 0;
    while let Some(c) = node.child(i) {
        if let Some(name) = first_ident(c, bytes) {
            return Some(name);
        }
        i += 1;
    }
    None
}

fn imported_names(node: Node<'_>, bytes: &[u8]) -> Vec<String> {
    let mut names = Vec::new();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        if matches!(
            n.kind(),
            "identifier" | "type_identifier" | "dotted_name" | "property_identifier" | "name"
        ) && let Ok(text) = n.utf8_text(bytes)
        {
            let name = text
                .trim()
                .rsplit(['.', '\\'])
                .next()
                .unwrap_or(text)
                .trim();
            if !name.is_empty()
                && !matches!(name, "crate" | "super" | "self" | "as" | "from" | "import")
            {
                names.push(name.to_string());
            }
        }
        let mut i = 0;
        while let Some(c) = n.child(i) {
            stack.push(c);
            i += 1;
        }
    }
    names.sort();
    names.dedup();
    names
}

fn import_source(node: Node<'_>, bytes: &[u8]) -> Option<String> {
    if let Some(src) = node.child_by_field_name("source") {
        return src
            .utf8_text(bytes)
            .ok()
            .map(|s| s.trim_matches(|c| c == '"' || c == '\'').to_string());
    }
    None
}

/// Whether names under a node of `kind` sit in a call or an import;
/// `None` when the node above decides.
pub(super) fn call_scope(kind: &str) -> Option<bool> {
    match kind {
        "call_expression"
        | "call"
        | "macro_invocation"
        | "method_invocation"
        | "invocation_expression"
        | "function_call_expression"
        | "member_call_expression"
        | "nullsafe_member_call_expression"
        | "scoped_call_expression"
        | "use_declaration"
        | "import_statement"
        | "import_from_statement"
        | "import_spec"
        | "import_declaration"
        | "using_directive"
        | "preproc_include"
        | "namespace_use_declaration"
        | "extends_clause"
        | "class_heritage"
        | "implements_clause"
        | "superclass"
        | "super_interfaces"
        | "extends_interfaces"
        | "base_class_clause"
        | "base_list"
        | "base_clause"
        | "class_interface_clause" => Some(true),
        "function_item"
        | "function_declaration"
        | "function_definition"
        | "arrow_function"
        | "function_expression"
        | "method_definition"
        | "method_declaration"
        | "class_declaration"
        | "class_definition"
        | "impl_item"
        | "struct_item" => Some(false),
        _ => None,
    }
}

fn last_ident(node: Node<'_>, bytes: &[u8]) -> Option<String> {
    if matches!(
        node.kind(),
        "type_arguments" | "type_argument_list" | "type_parameters"
    ) {
        return None;
    }
    if matches!(
        node.kind(),
        "identifier"
            | "type_identifier"
            | "field_identifier"
            | "property_identifier"
            | "constant"
            | "name"
    ) {
        return node
            .utf8_text(bytes)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
    }
    let mut cursor = node.walk();
    if !cursor.goto_last_child() {
        return None;
    }
    loop {
        if let Some(name) = last_ident(cursor.node(), bytes) {
            return Some(name);
        }
        if !cursor.goto_previous_sibling() {
            return None;
        }
    }
}

fn field_text(node: Node<'_>, field: &str, bytes: &[u8]) -> Option<String> {
    node.child_by_field_name(field)
        .and_then(|n| n.utf8_text(bytes).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn has_ancestor(node: Node<'_>, target: &str) -> bool {
    if let Some(found) = walk::has_ancestor(target) {
        return found;
    }
    let mut cur = node.parent();
    while let Some(p) = cur {
        if p.kind() == target {
            return true;
        }
        cur = p.parent();
    }
    false
}

fn has_child_kind(node: Node<'_>, target: &str) -> bool {
    find_child_kind(node, target).is_some()
}

fn find_child_kind<'a>(node: Node<'a>, target: &str) -> Option<Node<'a>> {
    let mut i = 0;
    while let Some(c) = node.child(i) {
        if c.kind() == target {
            return Some(c);
        }
        i += 1;
    }
    None
}

fn has_child_text(node: Node<'_>, kind: &str, needles: &[&str], bytes: &[u8]) -> bool {
    let mut i = 0;
    while let Some(c) = node.child(i) {
        if c.kind() == kind
            && let Ok(text) = c.utf8_text(bytes)
            && needles
                .iter()
                .any(|n| text.split_whitespace().any(|w| w == *n))
        {
            return true;
        }
        i += 1;
    }
    false
}

fn signature_before_body(node: Node<'_>, bytes: &[u8], stops: &[&str]) -> String {
    let Ok(raw) = node.utf8_text(bytes) else {
        return String::new();
    };
    let mut cut = raw.len();
    for stop in stops {
        // A longer stop may start before `cut` and end after it.
        let mut end = (cut + stop.len() - 1).min(raw.len());
        while !raw.is_char_boundary(end) {
            end += 1;
        }
        if let Some(pos) = raw[..end].find(stop) {
            cut = cut.min(pos);
        }
    }
    let collapsed: String = raw[..cut].split_whitespace().collect::<Vec<_>>().join(" ");
    match collapsed.char_indices().nth(MAX_SIG_CHARS) {
        Some((idx, _)) => format!("{}...", collapsed[..idx].trim_end()),
        None => collapsed,
    }
}

fn is_noise(ident: &str) -> bool {
    matches!(
        ident,
        "self"
            | "Self"
            | "super"
            | "crate"
            | "bool"
            | "char"
            | "str"
            | "String"
            | "Vec"
            | "Option"
            | "Result"
            | "true"
            | "false"
            | "None"
            | "Some"
            | "Ok"
            | "Err"
            | "int"
            | "void"
            | "number"
            | "string"
            | "boolean"
            | "nil"
            | "let"
            | "fn"
            | "pub"
            | "mut"
            | "const"
            | "return"
            | "if"
            | "else"
            | "for"
            | "while"
            | "match"
            | "impl"
            | "use"
            | "mod"
            | "struct"
            | "enum"
            | "trait"
            | "type"
            | "where"
            | "async"
            | "await"
            | "from"
            | "import"
            | "export"
            | "class"
            | "function"
            | "var"
            | "def"
            | "package"
            | "func"
    )
}

fn edge(
    src: Option<usize>,
    dst_name: String,
    kind: &'static str,
    line: usize,
    import_path: Option<String>,
) -> ExtractedEdge {
    ExtractedEdge {
        src_symbol: src,
        dst_name,
        kind,
        line,
        import_path,
        import_orig: None,
    }
}

fn import_edge(
    src: Option<usize>,
    local: String,
    orig: String,
    line: usize,
    import_path: Option<String>,
) -> ExtractedEdge {
    ExtractedEdge {
        src_symbol: src,
        dst_name: local,
        kind: "imports",
        line,
        import_path,
        import_orig: Some(orig),
    }
}

const DOC_CHARS: usize = 600;
const DOC_LINES: usize = 40;

fn hash_comments(lang: Lang) -> bool {
    matches!(lang, Lang::Python | Lang::Ruby | Lang::Bash)
}

fn clean_doc(text: &str) -> String {
    let mut out = String::new();
    for word in text.split_whitespace() {
        let word = word
            .trim_start_matches("<summary>")
            .trim_end_matches("</summary>");
        if word.is_empty() || !word.chars().any(char::is_alphanumeric) {
            continue;
        }
        if out.len() + word.len() > DOC_CHARS {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

fn is_directive(text: &str) -> bool {
    let t = text.trim_start();
    [
        "eslint",
        "prettier",
        "@ts-",
        "nolint",
        "go:",
        "noqa",
        "type:",
        "pylint",
        "rubocop",
        "frozen_string_literal",
        "shellcheck",
        "region",
        "endregion",
        "SAFETY",
        "Copyright",
        "SPDX",
        "istanbul",
        "c8 ",
        "biome-ignore",
        "@flow",
        "jshint",
    ]
    .iter()
    .any(|d| t.starts_with(d))
}

/// The text of a one-line comment.
fn line_comment(line: &str, lang: Lang) -> Option<&str> {
    let t = line.trim();
    if hash_comments(lang) || (lang == Lang::Php && t.starts_with('#') && !t.starts_with("#[")) {
        return t
            .strip_prefix('#')
            .filter(|r| !r.starts_with('!'))
            .map(|r| r.trim_start_matches('#'));
    }
    let rest = t.strip_prefix("//")?;
    if lang == Lang::Rust && rest.starts_with('!') {
        return None;
    }
    Some(rest.trim_start_matches(['/', '!']))
}

/// A line that may sit between a doc comment and its definition.
fn is_attribute(line: &str, lang: Lang) -> bool {
    let t = line.trim();
    match lang {
        Lang::Rust | Lang::Php => t.starts_with("#["),
        Lang::CSharp => t.starts_with('[') && t.ends_with(']'),
        Lang::Go => t == "type (",
        Lang::Cpp | Lang::C => t.starts_with("template") || t.starts_with("[["),
        Lang::Python | Lang::Java | Lang::TypeScript | Lang::Tsx | Lang::JavaScript => {
            t.starts_with('@')
        }
        _ => false,
    }
}

/// The comment block that ends right above line index `above`.
fn comment_above(lines: &[&str], lang: Lang, above: usize) -> String {
    let mut i = above.min(lines.len());
    let mut skipped = 0;
    while i > 0 && skipped < 6 {
        let t = lines[i - 1].trim();
        if is_attribute(t, lang) {
            i -= 1;
            skipped += 1;
            continue;
        }
        // An attribute spread over several lines.
        if matches!(lang, Lang::Rust | Lang::Php) && t.ends_with(']') && !t.starts_with("//") {
            let open = (i.saturating_sub(8)..i)
                .rev()
                .find(|&j| lines[j].trim().starts_with("#["));
            if let Some(j) = open
                && lines[j..i - 1].iter().all(|l| !l.trim().ends_with(']'))
            {
                i = j;
                skipped += 1;
                continue;
            }
        }
        break;
    }
    let mut parts: Vec<&str> = Vec::new();
    while i > 0 && parts.len() < DOC_LINES {
        let t = lines[i - 1].trim();
        if let Some(text) = line_comment(t, lang) {
            if !is_directive(text) {
                parts.push(text);
            }
            i -= 1;
            continue;
        }
        if !hash_comments(lang) && t.ends_with("*/") && parts.is_empty() {
            let Some(open) = (i.saturating_sub(DOC_LINES * 2)..i)
                .rev()
                .find(|&j| lines[j].contains("/*"))
            else {
                break;
            };
            if !lines[open].trim().starts_with("/*") || lines[open].trim().starts_with("/*!") {
                break;
            }
            let text: Vec<&str> = lines[open..i]
                .iter()
                .map(|l| {
                    l.trim()
                        .trim_start_matches("/*")
                        .trim_end_matches("*/")
                        .trim_start_matches(['*', '!'])
                })
                .collect();
            let joined = text.join(" ");
            return if is_directive(&joined) {
                String::new()
            } else {
                clean_doc(&joined)
            };
        }
        break;
    }
    parts.reverse();
    clean_doc(&parts.join(" "))
}

/// A Python string literal opening at line index `at`.
fn docstring(lines: &[&str], at: usize) -> Option<String> {
    let first = lines.get(at)?.trim();
    let first = first.trim_start_matches(['r', 'u', 'R', 'U']);
    let quote = ["\"\"\"", "'''"].into_iter().find(|q| first.starts_with(q));
    let Some(quote) = quote else {
        let q = first.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let inner = first[1..].strip_suffix(q)?;
        return Some(clean_doc(inner));
    };
    let rest = &first[3..];
    if let Some((text, _)) = rest.split_once(quote) {
        return Some(clean_doc(text));
    }
    let mut text = rest.to_string();
    for line in lines.iter().skip(at + 1).take(DOC_LINES) {
        text.push(' ');
        if let Some((last, _)) = line.split_once(quote) {
            text.push_str(last);
            break;
        }
        text.push_str(line);
    }
    Some(clean_doc(&text))
}

/// The doc comment of the symbol on lines `start..=end` (from 1).
pub fn doc_comment(lines: &[&str], lang: Lang, kind: &str, start: usize, end: usize) -> String {
    let at = start.saturating_sub(1);
    if at >= lines.len() {
        return String::new();
    }
    if lang == Lang::Python && matches!(kind, "function" | "method" | "class") {
        let last = end.min(lines.len()).min(at + 20);
        let head = (at..last).find(|&i| {
            let code = lines[i].split('#').next().unwrap_or("").trim_end();
            code.ends_with(':')
        });
        if let Some(head) = head {
            let body = (head + 1..end.min(lines.len()))
                .find(|&i| !lines[i].trim().is_empty() && !lines[i].trim().starts_with('#'));
            if let Some(doc) = body.and_then(|i| docstring(lines, i)) {
                return doc;
            }
        }
    }
    comment_above(lines, lang, at)
}

/// What the comment at the top of a file says about the whole file.
pub fn file_doc(lines: &[&str], lang: Lang) -> String {
    let mut i = lines
        .iter()
        .position(|l| {
            let t = l.trim();
            !t.is_empty() && !t.starts_with("#!") && !(lang == Lang::Python && t.starts_with('#'))
        })
        .unwrap_or(lines.len());
    match lang {
        Lang::Rust => {
            let text: Vec<&str> = lines[i..]
                .iter()
                .map_while(|l| l.trim().strip_prefix("//!"))
                .take(DOC_LINES)
                .collect();
            clean_doc(&text.join(" "))
        }
        Lang::Python => docstring(lines, i).unwrap_or_default(),
        _ => {
            let from = i;
            while i < lines.len() && i - from < DOC_LINES {
                let t = lines[i].trim();
                if line_comment(t, lang).is_some() {
                    i += 1;
                } else if t.starts_with("/*") && !hash_comments(lang) {
                    match (i..lines.len().min(from + DOC_LINES)).find(|&j| lines[j].contains("*/"))
                    {
                        Some(j) => i = j + 1,
                        None => break,
                    }
                } else {
                    break;
                }
            }
            // Only a block set apart from the code below is about the file.
            let apart = lines.get(i).is_some_and(|l| {
                let t = l.trim();
                t.is_empty() || t.starts_with("package ")
            });
            if i == from || !apart {
                return String::new();
            }
            let text = lines[from..i].join(" ").to_ascii_lowercase();
            if text.contains("copyright") || text.contains("license") || text.contains("spdx") {
                return String::new();
            }
            comment_above(lines, lang, i)
        }
    }
}
