//! The text of an [`Ir`] for a reader: one line per operation, values as `v1`,
//! joins with what comes over each edge.

use super::*;
use std::fmt::Write;

pub(in crate::engine) fn dump(ir: &Ir<'_>) -> String {
    let mut out = format!("function {}({}{})\n", ir.proto, ir.parameters, if ir.vararg { ", ..." } else { "" });
    let list = |values: &mut dyn Iterator<Item = ValueId>| {
        values.map(|value| format!("v{}", value.0)).collect::<Vec<_>>().join(", ")
    };
    for (at, block) in ir.blocks.iter().enumerate() {
        let id = BlockId(at as u32);
        write!(out, "b{at}{}", if block.live { "" } else { " dead" }).unwrap();
        for &edge in ir.entries(id) {
            write!(out, " <b{}", ir.edges[edge.index()].source.0).unwrap();
        }
        if block.lands != at as u32 {
            match block.lands {
                END => out.push_str(" lands: return"),
                lands if lands > END => write!(out, " lands: return r{}", lands >> 8 & 0xff).unwrap(),
                lands => write!(out, " lands: b{lands}").unwrap(),
            }
        }
        out.push('\n');
        for join in ir.joins(id) {
            let value = ir.value(join);
            let inputs = list(&mut ir.inputs(join).iter().copied());
            writeln!(out, "    v{} = join({inputs}){}", join.0, about(value)).unwrap();
        }
        for op in block.ops.range() {
            let id = OpId(op as u32);
            let op = ir.op(id);
            if op.form == Form::Dead {
                continue;
            }
            write!(out, "  {:4} ", op.pc.0).unwrap();
            if ir.line(id) != 0 {
                write!(out, "[{}] ", ir.line(id)).unwrap();
            }
            if !op.writes.is_empty() {
                write!(out, "{} = ", list(&mut op.writes.range().map(|value| ValueId(value as u32)))).unwrap();
            }
            write!(out, "{}", format!("{:?}", op.code).trim_start_matches("LOP_")).unwrap();
            if op.form != Form::Plain {
                write!(out, " {:?}", op.form).unwrap();
            }
            write!(out, "({})", list(&mut ir.operands(id).iter().copied())).unwrap();
            if let Some(constant) = ir.constant(id) {
                write!(out, " {constant:?}").unwrap();
            }
            if op.closure.known() {
                let site = ir.closures[op.closure.index()];
                write!(out, " function {} {:?}", site.child.0, &ir.captures[site.captures.range()]).unwrap();
            }
            if op.consumes.known() {
                write!(out, " all of {}", ir.packs[op.consumes.index()].producer.0).unwrap();
            }
            if op.produces.known() {
                write!(out, " {:?}", ir.packs[op.produces.index()].demand).unwrap();
            }
            if let Some(builtin) = op.builtin {
                write!(out, " builtin {builtin}").unwrap();
            }
            write!(out, "  {:?}", op.effect).unwrap();
            for value in op.writes.range() {
                out.push_str(&about(&ir.values[value]));
            }
            out.push('\n');
        }
        for edge in ir.successors(id) {
            writeln!(out, "    {:?} b{}", edge.kind, edge.target.0).unwrap();
        }
    }
    out
}

fn about(value: &Value) -> String {
    let mut out = format!(" r{}", value.reg.0);
    if value.kind != Kind::Unknown {
        write!(out, " {:?}", value.kind).unwrap();
    }
    write!(out, " reads {}", value.reads).unwrap();
    if value.joined != 0 {
        write!(out, " joined {}", value.joined).unwrap();
    }
    if value.range.known() {
        write!(out, " range {}", value.range.0).unwrap();
    }
    out
}
