//! Syntax facts keep the receiver, selector field and branch polarity together.
//! No string literal by itself identifies an implementation.
use super::Position;
use crate::{
    ast_parser::{node_text, utf16_column},
    types::CallRange,
};
use serde::{Deserialize, Serialize};
use tree_sitter::Node;

#[derive(Default, Debug, Clone, Serialize, Deserialize)]
pub struct Facts {
    pub(crate) disabled: Vec<(String, Test)>,
    pub(super) initializers: Vec<Construction>,
    pub(super) returns: Vec<Option<Construction>>,
    pub(super) writes: Vec<Store>,
    pub(super) guards: Vec<(CallRange, Vec<(Test, Position)>)>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Construction {
    pub ty: String,
    pub args: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Store {
    pub dst: String,
    pub value: String,
    pub allocation: Option<Construction>,
    pub at: (usize, usize),
    pub local: bool,
    pub conditional: bool,
    pub end: Position,
    pub block_end: Option<Position>,
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub(crate) struct Test {
    pub path: String,
    pub equal: bool,
    pub value: String,
}

pub(super) fn plain(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn unwrap(mut n: Node) -> Node {
    while matches!(
        n.kind(),
        "parenthesized_expression" | "condition_clause" | "argument_list"
    ) && n.named_child_count() == 1
    {
        n = n.named_child(0).unwrap();
    }
    n
}
fn literal(n: Node, src: &[u8]) -> Option<String> {
    let n = unwrap(n);
    matches!(
        n.kind(),
        "string_literal" | "true" | "false" | "number_literal" | "char_literal"
    )
    .then(|| node_text(n, src).to_string())
}
fn place(n: Node, src: &[u8]) -> Option<String> {
    let n = unwrap(n);
    let value = |k: &str| n.child_by_field_name(k);
    match n.kind() {
        "identifier" | "field_identifier" | "qualified_identifier" | "this" => {
            Some(node_text(n, src).into())
        }
        "field_expression" => Some(format!(
            "{}.{}",
            place(value("argument")?, src)?,
            node_text(value("field")?, src)
        )),
        "subscript_expression" => {
            let ix = value("index").or_else(|| value("indices")?.named_child(0))?;
            Some(format!(
                "{}[{}]",
                place(value("argument")?, src)?,
                literal(ix, src)?
            ))
        }
        "call_expression" => {
            let field = value("function")?;
            let key = node_text(field.child_by_field_name("field")?, src);
            let base = place(field.child_by_field_name("argument")?, src)?;
            let args = value("arguments")?;
            match (key, args.named_child_count()) {
                ("toString", 0) => Some(base),
                ("value" | "at", 1) => {
                    Some(format!("{base}[{}]", literal(args.named_child(0)?, src)?))
                }
                _ => None,
            }
        }
        _ => None,
    }
}
fn construction(n: Node, src: &[u8]) -> Option<Construction> {
    let (ty, args) = match n.kind() {
        "field_initializer" => (n.named_child(0)?, n.named_child(1)),
        "new_expression" => (
            n.child_by_field_name("type")?,
            n.child_by_field_name("arguments"),
        ),
        _ => return None,
    };
    let args = args
        .map(|a| {
            a.named_children(&mut a.walk())
                .filter(|c| c.kind() != "comment")
                .map(|c| {
                    place(c, src)
                        .or_else(|| literal(c, src))
                        .unwrap_or_default()
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Construction {
        ty: node_text(ty, src).to_string(),
        args,
    })
}

fn required(n: Node, positive: bool, src: &[u8], out: &mut Vec<Test>) {
    let n = unwrap(n);
    let op = n.child_by_field_name("operator").map(|x| node_text(x, src));
    if op == Some("!") {
        if let Some(a) = n.child_by_field_name("argument") {
            required(a, !positive, src, out);
        }
    } else if let (Some(a), Some(b)) = (
        n.child_by_field_name("left"),
        n.child_by_field_name("right"),
    ) {
        match op {
            Some("&&") if positive => {
                required(a, true, src, out);
                required(b, true, src, out);
            }
            Some("||") if !positive => {
                required(a, false, src, out);
                required(b, false, src, out);
            }
            Some("==" | "!=") => {
                for (x, y) in [(a, b), (b, a)] {
                    if let (Some(path), Some(value)) = (place(x, src), literal(y, src)) {
                        out.push(Test {
                            path,
                            equal: positive == (op == Some("==")),
                            value,
                        });
                        break;
                    }
                }
            }
            _ => (),
        }
    } else if let Some(path) = place(n, src) {
        out.push(Test {
            path,
            equal: true,
            value: positive.to_string(),
        });
    }
}

impl Facts {
    pub(crate) fn constructor(&mut self, func: Node, src: &[u8]) {
        for list in func
            .named_children(&mut func.walk())
            .filter(|n| n.kind() == "field_initializer_list")
        {
            for init in list.named_children(&mut list.walk()) {
                if let Some(c) = construction(init, src) {
                    if let Some(cond) = init
                        .named_child(1)
                        .map(unwrap)
                        .filter(|n| n.kind() == "conditional_expression")
                    {
                        if let (Some(test), Some(arm)) = (
                            cond.child_by_field_name("condition"),
                            cond.child_by_field_name("consequence"),
                        ) {
                            if node_text(arm, src) == "nullptr" {
                                let mut enabled = Vec::new();
                                required(test, false, src, &mut enabled);
                                if enabled.len() == 1 {
                                    self.disabled.push((c.ty.clone(), enabled.remove(0)));
                                }
                            }
                        }
                    }
                    self.initializers.push(c);
                }
            }
        }
    }

    pub(crate) fn returned(&mut self, n: Node, src: &[u8]) {
        let Some(value) = n.named_child(0) else {
            return;
        };
        if matches!(value.kind(), "null" | "nullptr") || node_text(value, src) == "nullptr" {
            return;
        }
        self.returns.push(construction(unwrap(value), src));
    }

    pub(crate) fn store(&mut self, n: Node, name: Option<&str>, src: &[u8]) {
        let (dst, rhs) = if let Some(name) = name {
            (name.to_owned(), n.child_by_field_name("value"))
        } else {
            let Some(dst) = n.child_by_field_name("left").and_then(|l| place(l, src)) else {
                return;
            };
            (dst, n.child_by_field_name("right"))
        };
        if rhs.is_none() && name.is_none() {
            return;
        }
        let mut conditional = n
            .child_by_field_name("operator")
            .is_some_and(|o| node_text(o, src) != "=");
        let mut end = (usize::MAX, usize::MAX);
        let mut block_end = None;
        let mut p = n.parent();
        while let Some(parent) = p {
            if parent.kind() == "function_definition" {
                break;
            }
            if parent.kind() == "compound_statement" {
                let pos = parent.end_position();
                let stop = (
                    pos.row + 1,
                    utf16_column(src, parent.end_byte(), pos.column),
                );
                if name.is_some() {
                    end = stop;
                    break;
                }
                if !conditional && block_end.is_none() {
                    block_end = Some(stop);
                }
            }
            if matches!(
                parent.kind(),
                "if_statement"
                    | "conditional_expression"
                    | "case_statement"
                    | "while_statement"
                    | "for_statement"
                    | "lambda_expression"
            ) {
                conditional = true;
            }
            p = parent.parent();
        }
        let pos = n.end_position();
        let value = rhs
            .map(|rhs| {
                literal(rhs, src)
                    .or_else(|| place(rhs, src))
                    .unwrap_or_else(|| {
                        if node_text(rhs, src) == "nullptr" {
                            "nullptr".into()
                        } else {
                            String::new()
                        }
                    })
            })
            .unwrap_or_default();
        self.writes.push(Store {
            dst,
            value,
            allocation: rhs.and_then(|r| construction(r, src)),
            local: name.is_some(),
            conditional,
            end,
            block_end,
            at: (pos.row + 1, utf16_column(src, n.end_byte(), pos.column)),
        });
    }

    pub(crate) fn call(&mut self, call: Node, range: CallRange, src: &[u8]) {
        let mut tests = Vec::new();
        let mut record = |node: Node, positive: bool| {
            let mut terms = Vec::new();
            required(node, positive, src, &mut terms);
            let pos = node.start_position();
            let at = (
                pos.row + 1,
                utf16_column(src, node.start_byte(), pos.column),
            );
            tests.extend(terms.into_iter().map(|t| (t, at)));
        };
        let mut child = call;
        while let Some(parent) = child.parent() {
            match parent.kind() {
                "function_definition" => break,
                "if_statement" | "conditional_expression" => {
                    if let Some(test) = parent.child_by_field_name("condition") {
                        if test != child {
                            record(
                                test,
                                parent.child_by_field_name("alternative") != Some(child),
                            );
                        }
                    }
                }
                "binary_expression" if parent.child_by_field_name("right") == Some(child) => {
                    if let (Some(left), Some(op)) = (
                        parent.child_by_field_name("left"),
                        parent.child_by_field_name("operator"),
                    ) {
                        match node_text(op, src) {
                            "&&" => record(left, true),
                            "||" => record(left, false),
                            _ => (),
                        }
                    }
                }
                "compound_statement" => {
                    let mut prev = child.prev_named_sibling();
                    while let Some(n) = prev {
                        if n.kind() == "if_statement"
                            && n.child_by_field_name("alternative").is_none()
                        {
                            if let (Some(cond), Some(mut arm)) = (
                                n.child_by_field_name("condition"),
                                n.child_by_field_name("consequence"),
                            ) {
                                if arm.kind() == "compound_statement" && arm.named_child_count() > 0
                                {
                                    arm = arm.named_child(arm.named_child_count() - 1).unwrap();
                                }
                                if arm.kind() == "return_statement" {
                                    record(cond, false);
                                }
                            }
                        }
                        // A write or another statement may invalidate the prior guard.
                        if !matches!(n.kind(), "comment" | "if_statement") {
                            break;
                        }
                        prev = n.prev_named_sibling();
                    }
                }
                _ => (),
            }
            child = parent;
        }
        if !tests.is_empty() {
            self.guards.push((range, tests));
        }
    }
}
