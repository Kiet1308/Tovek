//! Text Luau folded constant string arguments into: `"FAIL: " .. name` as
//! `"FAIL: first"`, `` `{name}: {err}` `` as `` `first: {err}` ``
//! (`foldBinary`, `compileExprInterpString`). Each parameter is the string
//! that stands where the helper reads it, bound like any argument.
use super::{Bindings, MatchCtx, spreads_into_parameter, unify_rvalue};
use crate::{BinaryOperation, Literal, MethodCall, RValue, Select};

/// A part of a text: written out, or the value put there.
enum Piece<'a> {
    Text(Vec<u8>),
    Hole(&'a RValue),
}

/// The most steps aligning one text takes.
const STEP_LIMIT: usize = 1024;

/// Unifies a concatenation or an interpolated string of the pattern with a
/// text the site holds more of as constants; `None` where the two are no
/// such pair.
pub(super) fn unify(ctx: &MatchCtx, p: &RValue, c: &RValue, b: &mut Bindings) -> Option<Result<(), ()>> {
    let (RValue::Binary(_) | RValue::MethodCall(_) | RValue::Select(Select::MethodCall(_))) = p else { return None };
    let site = match c {
        RValue::Literal(Literal::String(text)) => vec![Piece::Text(text.clone())],
        RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call))
            if matches!(p, RValue::MethodCall(pattern) | RValue::Select(Select::MethodCall(pattern))
                if call.method == "format" && pattern.arguments.len() > call.arguments.len() && pattern.value != call.value) =>
        {
            let mut site = Vec::new();
            interpolation(call, &mut site)?;
            site
        }
        _ => return None,
    };
    let mut pattern = Vec::new();
    pieces(p, b, &mut pattern)?;
    b.folded = true;
    let (mut steps, mut found) = (0, Vec::new());
    align(ctx, &pattern, &site, 0, &mut Vec::new(), &mut found, &mut steps);
    // Where two arguments share a text more than one way, the copy does not
    // tell them.
    let [holes] = found.as_slice() else { return Some(Err(())) };
    let values = pattern.iter().filter_map(|piece| match piece {
        Piece::Hole(value) => Some(*value),
        Piece::Text(_) => None,
    });
    let mut unify = |(value, hole): (&RValue, &Filled)| match hole {
        Filled::Text(text) => unify_rvalue(ctx, value, &RValue::Literal(Literal::String(text.clone())), b),
        Filled::Site(site) if spreads_into_parameter(ctx, Some(value), Some(site)) => Err(()),
        Filled::Site(site) => unify_rvalue(ctx, value, site, b),
    };
    Some(values.zip(holes).try_for_each(&mut unify))
}

/// What a hole of the pattern is at the site.
#[derive(Clone)]
enum Filled<'a> {
    Text(Vec<u8>),
    Site(&'a RValue),
}

/// The parts of `value`: a concatenation's operands, an interpolated
/// string's text and values. A parameter already bound to a string is text.
fn pieces<'a>(value: &'a RValue, b: &Bindings, out: &mut Vec<Piece<'a>>) -> Option<()> {
    match value {
        RValue::Literal(Literal::String(text)) => out.push(Piece::Text(text.clone())),
        RValue::Local(local) if let Some(RValue::Literal(Literal::String(text))) = b.params.get(local) => {
            out.push(Piece::Text(text.clone()));
        }
        RValue::Binary(binary) if binary.operation == BinaryOperation::Concat => {
            pieces(&binary.left, b, out)?;
            pieces(&binary.right, b, out)?;
        }
        RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) if out.is_empty() => interpolation(call, out)?,
        RValue::Local(_) => out.push(Piece::Hole(value)),
        _ => return None,
    }
    for at in (0..out.len()).rev() {
        if let Piece::Hole(RValue::Local(local)) = &out[at]
            && let Some(RValue::Literal(Literal::String(text))) = b.params.get(local)
        {
            out[at] = Piece::Text(text.clone());
        }
    }
    Some(())
}

/// The parts of `` `a{x}b` ``, which Luau compiles to `("a%*b"):format(x)`.
fn interpolation<'a>(call: &'a MethodCall, out: &mut Vec<Piece<'a>>) -> Option<()> {
    let RValue::Literal(Literal::String(format)) = call.value.as_ref() else { return None };
    if call.method != "format" {
        return None;
    }
    let mut arguments = call.arguments.iter();
    let mut text = Vec::new();
    let mut bytes = format.iter();
    while let Some(&byte) = bytes.next() {
        match (byte, if byte == b'%' { bytes.next() } else { None }) {
            (b'%', Some(b'%')) => text.push(b'%'),
            (b'%', Some(b'*')) => {
                out.push(Piece::Text(std::mem::take(&mut text)));
                out.push(Piece::Hole(arguments.next()?));
            }
            (b'%', _) => return None,
            (byte, _) => text.push(byte),
        }
    }
    out.push(Piece::Text(text));
    arguments.next().is_none().then_some(())
}

/// Each way the pattern's parts line up with the site's, from `offset` of
/// the site's first one: at most two.
fn align<'a>(ctx: &MatchCtx, pattern: &[Piece], site: &[Piece<'a>], offset: usize, holes: &mut Vec<Filled<'a>>, found: &mut Vec<Vec<Filled<'a>>>, steps: &mut usize) {
    *steps += 1;
    if *steps > STEP_LIMIT || found.len() > 1 {
        // Past the limit nothing is known to be the only way.
        if *steps > STEP_LIMIT {
            found.clear();
        }
        return;
    }
    let rest: &[u8] = match site.first() {
        Some(Piece::Text(text)) => &text[offset..],
        _ => &[],
    };
    let after = match site.first() {
        Some(Piece::Text(_)) => &site[1..],
        _ => site,
    };
    let Some((piece, pattern)) = pattern.split_first() else {
        if rest.is_empty() && after.is_empty() {
            found.push(holes.clone());
        }
        return;
    };
    match piece {
        Piece::Text(text) => {
            if rest.starts_with(text) {
                align(ctx, pattern, site, offset + text.len(), holes, found, steps);
            }
        }
        Piece::Hole(value) => {
            if rest.is_empty()
                && let Some((Piece::Hole(argument), after)) = after.split_first()
            {
                holes.push(Filled::Site(argument));
                align(ctx, pattern, after, 0, holes, found, steps);
                holes.pop();
            }
            if matches!(value, RValue::Local(local) if ctx.params.contains(local)) {
                for end in 0..=rest.len() {
                    // The text ends where the pattern's next one starts.
                    if matches!(pattern.first(), Some(Piece::Text(next)) if !rest[end..].starts_with(next))
                        || pattern.is_empty() && end < rest.len()
                    {
                        continue;
                    }
                    holes.push(Filled::Text(rest[..end].to_vec()));
                    align(ctx, pattern, site, offset + end, holes, found, steps);
                    holes.pop();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Binary, RcLocal};
    use rustc_hash::FxHashSet;

    fn text(value: &str) -> RValue {
        RValue::Literal(Literal::String(value.as_bytes().to_vec()))
    }

    fn format(template: &str, arguments: Vec<RValue>) -> RValue {
        MethodCall::new(text(template), "format".into(), arguments).into()
    }

    #[test]
    fn a_parameter_is_the_text_where_the_helper_reads_it() {
        let (name, err, site) = (RcLocal::default(), RcLocal::default(), RcLocal::default());
        let params = FxHashSet::from_iter([name.clone(), err.clone()]);
        let locals = FxHashSet::default();
        let ctx = MatchCtx { params: &params, locals: &locals, captures: None, fold: None, statement: true };
        let solve = |pattern: &RValue, copy: &RValue| {
            let mut bindings = Bindings::default();
            unify(&ctx, pattern, copy, &mut bindings).unwrap().ok()?;
            Some([&name, &err].map(|param| bindings.params.get(param).cloned()))
        };
        let both = format("%*: %* 100%%", vec![name.clone().into(), err.clone().into()]);
        assert_eq!(
            solve(&both, &format("a: b: %* 100%%", vec![site.clone().into()])),
            Some([Some(text("a: b")), Some(site.clone().into())])
        );
        assert_eq!(solve(&both, &text("a: b 100%")), Some([Some(text("a")), Some(text("b"))]));
        // Two ways to share the text.
        assert_eq!(solve(&both, &text("a: b: c 100%")), None);
        assert_eq!(solve(&both, &text("a, b 100%")), None);
        let concat = Binary::new(text("FAIL: "), name.clone().into(), BinaryOperation::Concat).into();
        assert_eq!(solve(&concat, &text("FAIL: x")), Some([Some(text("x")), None]));
        assert_eq!(solve(&concat, &text("PASS: x")), None);
    }
}
