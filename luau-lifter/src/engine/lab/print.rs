//! `print-spelled`, `print-seen`: the new printer against the old one where a
//! tree from the bridge says too little.

use crate::{
    deserializer::chunk::Chunk,
    engine::{bridge, print, tree},
};

/// The new printer, which has to find the spellings again that the old passes
/// gave the constants of the program.
pub(super) fn spelled(chunk: &Chunk, body: &ast::Block) -> Result<String, String> {
    use crate::engine::tree::{Binary, Expr, Id, List, Unary};
    use std::f64::consts::PI;
    let bridge::Bridged { mut tree, names, .. } = bridge::bridge(body, &chunk.string_table)?;
    let (mut math, mut vector) = (false, print::Constructor::Create);
    for at in 0..tree.exprs.len() {
        let number = |id: Id| if let Expr::Number(number) = tree.expr(id) { Some(number) } else { None };
        let member = |id: Id, library: &[u8]| match tree.expr(id) {
            Expr::Field { base, name } if matches!(tree.expr(base), Expr::Global(global) if tree.text(&chunk.string_table, global) == library) => {
                Some(tree.text(&chunk.string_table, name))
            }
            _ => None,
        };
        let folded = match tree.exprs[at] {
            Expr::Field { .. } if member(Id(at as u32), b"math") == Some(b"pi") => PI,
            Expr::Field { .. } if member(Id(at as u32), b"math") == Some(b"huge") => f64::INFINITY,
            Expr::Unary { op: Unary::Minus, value } => match (number(value), tree.expr(value)) {
                (Some(value), _) => -value,
                (_, Expr::Vector(vector)) => {
                    tree.vectors[vector as usize][..3].iter_mut().for_each(|part| *part = -*part);
                    tree.exprs[at] = Expr::Vector(vector);
                    continue;
                }
                _ => continue,
            },
            Expr::Binary { op, left, right } => match (op, number(left), number(right)) {
                (Binary::Div, Some(p), Some(q)) => p / q,
                (Binary::Mul, Some(turns), Some(PI)) => turns * PI,
                _ => continue,
            },
            Expr::Call { callee, args, count, .. } => {
                let args: Option<Vec<f64>> =
                    tree.list(List { start: args, len: count.into() }).iter().map(|&arg| number(arg)).collect();
                match (args.as_deref(), member(callee, b"math"), member(callee, b"Vector3")) {
                    (Some(&[degrees]), Some(b"rad"), _) => degrees * (PI / 180.0),
                    (Some(&[x, y, z]), _, Some(b"new")) => {
                        vector = print::Constructor::Vector3;
                        tree.vectors.push([x, y, z, 0.0]);
                        tree.exprs[at] = Expr::Vector(tree.vectors.len() as u32 - 1);
                        continue;
                    }
                    _ => continue,
                }
            }
            _ => continue,
        };
        math |= !matches!(tree.exprs[at], Expr::Binary { op: Binary::Div, .. });
        tree.exprs[at] = Expr::Number(folded);
    }
    let numbers =
        chunk.functions.iter().flat_map(|function| &function.constants).filter_map(|constant| match constant {
            crate::deserializer::constant::Constant::Number(number) => Some(*number),
            _ => None,
        });
    let spelling = print::Spelling::new(math, vector, false, numbers);
    print::print(&tree, &names, &chunk.string_table, &spelling, usize::MAX).ok_or("too long".into())
}

/// Both printers with an observer: the same functions, restored calls,
/// variables and comments at the same places, and the text of a print without.
pub(super) fn seen_alike(chunk: &Chunk, body: &ast::Block) -> Result<String, String> {
    use ast::formatter::{ClosureSyntaxKind as Old, SourcePosition, SourceSpan};
    use print::{Kind, Position, Role, What};
    let bridge::Bridged { tree, names, ids, bindings } = bridge::bridge(body, &chunk.string_table)?;
    let spelling = print::Spelling::default();
    let plain = print::print(&tree, &names, &chunk.string_table, &spelling, usize::MAX).ok_or("too long")?;
    let (text, events) =
        print::print_seen(&tree, &names, &chunk.string_table, &spelling, usize::MAX, false).ok_or("too long")?;
    let (old, occurrences, map) = ast::formatter::format_with_emission_map(body, Default::default(), true)
        .map_err(|_| "the old printer fails")?;
    if text != plain {
        return Err("an observer changes the text".into());
    }
    if text != old.replace(" -- parallel", "") {
        return Err("another text than the old one".into());
    }
    let position =
        |at: SourcePosition| Position { byte: at.byte_offset, line: at.line_one_based, column: at.column_one_based };
    let ends = |span: SourceSpan| (position(span.start), position(span.end));
    let (mut functions, mut calls, mut variables, mut comments) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for event in events {
        let ends = (event.start, event.end);
        match event.what {
            What::Function { function, kind, name } => {
                let Some(id) = ids[function.index()].clone() else { continue };
                let captures = &tree.bindings[tree.functions[function.index()].captures.range()];
                let captures: Vec<u64> = captures.iter().map(|local| bindings[local.index()]).collect();
                functions.push((id, kind, text[name].to_owned(), captures, ends));
            }
            What::Call(_) => calls.push(ends),
            What::Variable { local, role } => variables.push((bindings[local.index()], role, ends)),
            What::Comment(calls) => comments.push((print::comment(calls), ends)),
            What::Note => {}
        }
    }
    let old_functions: Vec<_> = occurrences
        .iter()
        .map(|old| {
            let kind = match old.syntax_kind {
                Old::Anonymous => Kind::Anonymous,
                Old::AssignedClosure => Kind::Assigned,
                Old::LocalFunction => Kind::Local,
                Old::NamedFunction => Kind::Named,
                Old::MethodFunction => Kind::Method,
            };
            let captures: Vec<u64> = old.upvalue_bindings.iter().map(ast::RcLocal::stable_id).collect();
            (old.function_id.clone(), kind, old.display_name.clone().unwrap_or_default(), captures, ends(old.span))
        })
        .collect();
    if functions != old_functions {
        let at = functions.iter().zip(&old_functions).position(|(a, b)| a != b);
        return Err(format!("functions: {:?}", at.map(|at| (&functions[at], &old_functions[at]))));
    }
    if map.omitted_occurrences + map.omitted_reconstructed_calls != 0 {
        return Err("more than the old observer takes".into());
    }
    let role = |role| match role {
        "declaration" => Role::Declaration,
        "function_declaration" => Role::FunctionDeclaration,
        "parameter" => Role::Parameter,
        "iteration_binding" => Role::Iteration,
        "read" => Role::Read,
        _ => Role::Target,
    };
    if !variables.iter().copied().eq(map.bindings.iter().map(|old| (old.binding_id, role(old.role), ends(old.span)))) {
        return Err("variables".into());
    }
    if !comments.iter().cloned().eq(map.annotations.iter().map(|old| (old.text.clone(), ends(old.span)))) {
        return Err("comments".into());
    }
    if !map.reconstructed_calls.iter().all(|old| calls.contains(&ends(old.span))) {
        return Err("restored calls".into());
    }
    Ok(text)
}
