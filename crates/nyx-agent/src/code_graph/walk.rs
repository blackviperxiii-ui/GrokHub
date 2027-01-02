//! One pass over a syntax tree, with the lookups extraction asks for at
//! every node answered from what the pass already knows.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::sync::OnceLock;

use tree_sitter::Node;

use super::extract::{self, ExtractedSymbol, Lang};

/// The parent and grandparent of a node.
pub type Up<'a> = [Option<Node<'a>>; 2];

pub fn up_from<'a>(node: Node<'a>) -> Up<'a> {
    let parent = node.parent();
    [parent, parent.and_then(|p| p.parent())]
}

/// Ancestor kinds [`has_ancestor`] answers for.
const WATCHED: &[&str] = &[
    "impl_item",
    "trait_item",
    "class_definition",
    "class_specifier",
    "struct_specifier",
    "class",
    "module",
];

/// What one node kind means to extraction.
#[derive(Clone, Copy, Default)]
struct Kind {
    name: bool,
    def: bool,
    edge: bool,
    scope: Option<bool>,
    watched: u8,
}

/// The kinds of one grammar, by kind id.
fn kinds(lang: Lang) -> &'static [Kind] {
    static TABLES: [OnceLock<Vec<Kind>>; 13] = [const { OnceLock::new() }; 13];
    TABLES[lang as usize].get_or_init(|| {
        let grammar = lang.ts_language();
        (0..grammar.node_kind_count())
            .map(|id| {
                let name = grammar.node_kind_for_id(id as u16).unwrap_or("");
                Kind {
                    name: matches!(
                        name,
                        "identifier"
                            | "type_identifier"
                            | "field_identifier"
                            | "property_identifier"
                            | "shorthand_field_identifier"
                            | "constant"
                            | "name"
                    ),
                    def: extract::DEF_KINDS.contains(&name),
                    edge: extract::EDGE_KINDS.contains(&name),
                    scope: extract::call_scope(name),
                    watched: WATCHED
                        .iter()
                        .position(|w| *w == name)
                        .map_or(0, |i| 1 << i),
                }
            })
            .collect()
    })
}

/// A visited node that may define a symbol or hold an edge.
pub struct At<'a> {
    pub name: bool,
    pub def: bool,
    pub edge: bool,
    pub in_call: bool,
    pub up: Up<'a>,
}

thread_local! {
    /// Which watched kinds are above the visited node.
    static ABOVE: Cell<Option<u8>> = const { Cell::new(None) };
}

/// Visit, parents first and children in order, every node under `root`
/// that may define a symbol or hold an edge. `visit` gets the state of
/// the node's parent and returns the state its children get.
pub fn collect<'a, S: Copy + Default>(
    root: Node<'a>,
    lang: Lang,
    mut visit: impl FnMut(Node<'a>, S, At<'a>) -> S,
) {
    let kinds = kinds(lang);
    let mut cursor = root.walk();
    // Per open node: the node, and the state its children get.
    let mut stack: Vec<(Node<'a>, S, bool, u8)> = Vec::new();
    loop {
        let node = cursor.node();
        let kind = kinds
            .get(usize::from(node.kind_id()))
            .copied()
            .unwrap_or_default();
        let (mut state, in_call, above) = stack
            .last()
            .map_or((S::default(), false, 0), |&(_, s, c, a)| (s, c, a));
        if kind.def || kind.edge || kind.name {
            let up = |n: usize| stack.len().checked_sub(n).map(|i| stack[i].0);
            ABOVE.set(Some(above));
            state = visit(
                node,
                state,
                At {
                    name: kind.name,
                    def: kind.def,
                    edge: kind.edge,
                    in_call,
                    up: [up(1), up(2)],
                },
            );
        }
        if cursor.goto_first_child() {
            stack.push((
                node,
                state,
                kind.scope.unwrap_or(in_call),
                above | kind.watched,
            ));
            continue;
        }
        while !cursor.goto_next_sibling() {
            if stack.pop().is_none() || !cursor.goto_parent() {
                ABOVE.set(None);
                return;
            }
        }
    }
}

/// Whether a watched ancestor of the visited node has kind `target`;
/// `None` outside [`collect`] or for a kind it doesn't watch.
pub fn has_ancestor(target: &str) -> Option<bool> {
    let above = ABOVE.get()?;
    let i = WATCHED.iter().position(|w| *w == target)?;
    Some(above & (1 << i) != 0)
}

/// What the pass over one file knows at the node it is visiting.
#[derive(Default)]
struct Pass {
    spans: Vec<(usize, usize)>,
    names: HashSet<(usize, usize)>,
    /// Symbols that start at or before the last byte asked about and may
    /// still hold it, in symbol order.
    open: Vec<usize>,
    next: usize,
    last: usize,
    in_call: bool,
}

thread_local! {
    static PASS: RefCell<Pass> = RefCell::new(Pass::default());
}

/// Run `f` with [`enclosing`], [`is_def_name`] and [`in_call`] answering
/// for `symbols`.
pub fn with_symbols<T>(symbols: &[ExtractedSymbol], f: impl FnOnce() -> T) -> T {
    PASS.with_borrow_mut(|p| {
        *p = Pass {
            spans: symbols.iter().map(|s| (s.start_byte, s.end_byte)).collect(),
            names: symbols.iter().map(|s| (s.name_start, s.name_end)).collect(),
            ..Pass::default()
        };
    });
    let out = f();
    PASS.with_borrow_mut(|p| *p = Pass::default());
    out
}

/// The last symbol whose span holds `byte`.
pub fn enclosing(byte: usize) -> Option<usize> {
    PASS.with_borrow_mut(|p| {
        if byte < p.last {
            p.open.clear();
            p.next = 0;
        }
        p.last = byte;
        let spans = &p.spans;
        p.open.retain(|&i| byte < spans[i].1);
        while p.next < spans.len() && spans[p.next].0 <= byte {
            if byte < spans[p.next].1 {
                p.open.push(p.next);
            }
            p.next += 1;
        }
        p.open.last().copied()
    })
}

pub fn is_def_name(start: usize, end: usize) -> bool {
    PASS.with_borrow(|p| p.names.contains(&(start, end)))
}

pub fn set_in_call(in_call: bool) {
    PASS.with_borrow_mut(|p| p.in_call = in_call);
}

pub fn in_call() -> bool {
    PASS.with_borrow(|p| p.in_call)
}
