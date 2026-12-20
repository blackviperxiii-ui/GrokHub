//! Tree-sitter extraction of symbols with ranges and typed references.

use std::sync::atomic::{AtomicUsize, Ordering};

use tree_sitter::{Node, Parser};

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
}

impl Lang {
    pub fn from_path(path: &std::path::Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "rs" => Some(Self::Rust),
            "ts" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            "js" | "jsx" | "mjs" | "cjs" => Some(Self::JavaScript),
            "py" => Some(Self::Python),
            "go" => Some(Self::Go),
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
        }
    }

    fn ts_language(self) -> tree_sitter::Language {
        match self {
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Self::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::Go => tree_sitter_go::LANGUAGE.into(),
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
    let bytes = src.as_bytes();
    let mut symbols = Vec::new();
    collect_defs(tree.root_node(), bytes, lang, None, &mut symbols);
    fill_qualified(&mut symbols, lang);
    let mut edges = Vec::new();
    collect_edges(tree.root_node(), bytes, lang, &symbols, &mut edges);
    contains_edges(&symbols, &mut edges);
    Some(ExtractedFile { symbols, edges })
}

fn collect_defs(
    node: Node<'_>,
    bytes: &[u8],
    lang: Lang,
    parent: Option<usize>,
    out: &mut Vec<ExtractedSymbol>,
) {
    let mut next_parent = parent;
    if let Some(sym) = definition_at(node, bytes, lang, parent) {
        next_parent = Some(out.len());
        out.push(sym);
    }
    let mut i = 0;
    while let Some(child) = node.child(i) {
        collect_defs(child, bytes, lang, next_parent, out);
        i += 1;
    }
}

fn definition_at(
    node: Node<'_>,
    bytes: &[u8],
    lang: Lang,
    parent: Option<usize>,
) -> Option<ExtractedSymbol> {
    let (name, kind, exported, signature) = match lang {
        Lang::Rust => rust_def(node, bytes)?,
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => js_def(node, bytes)?,
        Lang::Python => py_def(node, bytes)?,
        Lang::Go => go_def(node, bytes)?,
    };
    let (name_start, name_end) = node
        .child_by_field_name("name")
        .map(|n| (n.start_byte(), n.end_byte()))
        .unwrap_or((node.start_byte(), node.start_byte()));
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

fn rust_def(node: Node<'_>, bytes: &[u8]) -> Option<(String, &'static str, bool, String)> {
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
    ))
}

fn js_def(node: Node<'_>, bytes: &[u8]) -> Option<(String, &'static str, bool, String)> {
    let kind = match node.kind() {
        "function_declaration" | "generator_function_declaration" => "function",
        "method_definition" | "method_signature" => "method",
        "class_declaration" => "class",
        "interface_declaration" => "interface",
        "type_alias_declaration" => "type",
        "enum_declaration" => "enum",
        _ => return None,
    };
    let name = field_text(node, "name", bytes)?;
    if name.is_empty() {
        return None;
    }
    let exported = node
        .parent()
        .is_some_and(|p| p.kind() == "export_statement");
    Some((
        name,
        kind,
        exported,
        signature_before_body(node, bytes, &["{", ";"]),
    ))
}

fn py_def(node: Node<'_>, bytes: &[u8]) -> Option<(String, &'static str, bool, String)> {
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
    ))
}

fn go_def(node: Node<'_>, bytes: &[u8]) -> Option<(String, &'static str, bool, String)> {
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
            ))
        }
        _ => None,
    }
}

fn fill_qualified(symbols: &mut [ExtractedSymbol], lang: Lang) {
    let sep = match lang {
        Lang::Rust => "::",
        Lang::Python | Lang::Go => ".",
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => ".",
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

fn collect_edges(
    node: Node<'_>,
    bytes: &[u8],
    lang: Lang,
    symbols: &[ExtractedSymbol],
    edges: &mut Vec<ExtractedEdge>,
) {
    match lang {
        Lang::Rust => rust_edges(node, bytes, symbols, edges),
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => js_edges(node, bytes, symbols, edges),
        Lang::Python => py_edges(node, bytes, symbols, edges),
        Lang::Go => go_edges(node, bytes, symbols, edges),
    }
    let mut i = 0;
    while let Some(child) = node.child(i) {
        collect_edges(child, bytes, lang, symbols, edges);
        i += 1;
    }
}

fn rust_edges(
    node: Node<'_>,
    bytes: &[u8],
    symbols: &[ExtractedSymbol],
    edges: &mut Vec<ExtractedEdge>,
) {
    let line = node.start_position().row + 1;
    let src = enclosing(symbols, node.start_byte());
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
                if !name.is_empty()
                    && !is_noise(name)
                    && !is_def_name(symbols, node.start_byte(), node.end_byte())
                    && !in_call_or_import(node)
                {
                    edges.push(edge(src, name.to_string(), "references", line, None));
                }
            }
        }
        _ => {}
    }
}

fn js_edges(
    node: Node<'_>,
    bytes: &[u8],
    symbols: &[ExtractedSymbol],
    edges: &mut Vec<ExtractedEdge>,
) {
    let line = node.start_position().row + 1;
    let src = enclosing(symbols, node.start_byte());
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
                if !name.is_empty()
                    && !is_noise(name)
                    && !is_def_name(symbols, node.start_byte(), node.end_byte())
                    && !in_call_or_import(node)
                {
                    edges.push(edge(src, name.to_string(), "references", line, None));
                }
            }
        }
        _ => {}
    }
}

fn py_edges(
    node: Node<'_>,
    bytes: &[u8],
    symbols: &[ExtractedSymbol],
    edges: &mut Vec<ExtractedEdge>,
) {
    let line = node.start_position().row + 1;
    let src = enclosing(symbols, node.start_byte());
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
                if !name.is_empty()
                    && !is_noise(name)
                    && !is_def_name(symbols, node.start_byte(), node.end_byte())
                    && !in_call_or_import(node)
                {
                    edges.push(edge(src, name.to_string(), "references", line, None));
                }
            }
        }
        _ => {}
    }
}

fn go_edges(
    node: Node<'_>,
    bytes: &[u8],
    symbols: &[ExtractedSymbol],
    edges: &mut Vec<ExtractedEdge>,
) {
    let line = node.start_position().row + 1;
    let src = enclosing(symbols, node.start_byte());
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
                if !name.is_empty()
                    && !is_noise(name)
                    && !is_def_name(symbols, node.start_byte(), node.end_byte())
                    && !in_call_or_import(node)
                {
                    edges.push(edge(src, name.to_string(), "references", line, None));
                }
            }
        }
        _ => {}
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
            "identifier" | "type_identifier" | "nested_identifier"
        ) && let Some(name) = last_ident(n, bytes)
            && name != "extends"
            && name != "implements"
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
        "identifier" | "type_identifier" | "field_identifier" | "property_identifier"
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
            "identifier" | "type_identifier" | "dotted_name" | "property_identifier"
        ) && let Ok(text) = n.utf8_text(bytes)
        {
            let name = text.trim().rsplit('.').next().unwrap_or(text).trim();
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

fn enclosing(symbols: &[ExtractedSymbol], byte: usize) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (i, s) in symbols.iter().enumerate() {
        if s.start_byte <= byte && byte < s.end_byte {
            best = Some(i);
        }
    }
    best
}

fn is_def_name(symbols: &[ExtractedSymbol], start: usize, end: usize) -> bool {
    symbols
        .iter()
        .any(|s| s.name_start == start && s.name_end == end)
}

fn in_call_or_import(node: Node<'_>) -> bool {
    let mut cur = node.parent();
    while let Some(p) = cur {
        match p.kind() {
            "call_expression"
            | "call"
            | "macro_invocation"
            | "use_declaration"
            | "import_statement"
            | "import_from_statement"
            | "import_spec"
            | "extends_clause"
            | "class_heritage"
            | "implements_clause" => return true,
            "function_item"
            | "function_declaration"
            | "function_definition"
            | "class_declaration"
            | "class_definition"
            | "impl_item"
            | "struct_item" => {
                return false;
            }
            _ => {}
        }
        cur = p.parent();
    }
    false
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
        "identifier" | "type_identifier" | "field_identifier" | "property_identifier"
    ) {
        return node
            .utf8_text(bytes)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
    }
    let mut last = None;
    let mut i = 0;
    while let Some(c) = node.child(i) {
        if let Some(name) = last_ident(c, bytes) {
            last = Some(name);
        }
        i += 1;
    }
    last
}

fn field_text(node: Node<'_>, field: &str, bytes: &[u8]) -> Option<String> {
    node.child_by_field_name(field)
        .and_then(|n| n.utf8_text(bytes).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn has_ancestor(node: Node<'_>, target: &str) -> bool {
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
    let mut i = 0;
    while let Some(c) = node.child(i) {
        if c.kind() == target {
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
        if let Some(pos) = raw.find(stop) {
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
