//! Stores that are one statement together: `t.n += 1`, `a, b = f()`, `a, b = b, a`.

use super::{variables::Variables, *};

pub(super) fn find(ir: &Ir<'_>, operands: &mut Operands, variables: &Variables, plan: &mut Plan) {
    let _ = (ir, operands, variables, plan);
}
