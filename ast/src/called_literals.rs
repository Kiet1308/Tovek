//! Function literals that stand where they are called.
//!
//! A function the source called once was folded into that call, which hides it
//! in the middle of a statement:
//!
//! ```lua
//! local v2 = (function()               local function fn()
//!     v = 2                                v = 2
//!     return p + 3             -->         return p + 3
//! end)()                               end
//!                                      local v2 = fn()
//! ```
//!
//! Making a closure runs no code, so it can be made right above the statement.

use crate::{Assign, Block, Call, RValue, RcLocal, Select, Statement, Traverse, local_producers::{Ledger, Pass, Role}};

/// Declare the functions called in place that `kept` says had a variable, by
/// prototype, and those of recovered calls.
pub fn name_called_literals(body: &mut Block, kept: &dyn Fn(usize) -> bool) -> Option<Pass> {
    let mut ledger = Ledger::default();
    crate::functions::each(body, |body, _| in_block(body, kept, &mut ledger));
    let introduced_locals = ledger.records.len() + ledger.omitted_records;
    (introduced_locals != 0).then_some(Pass {
        pass: "called_literals",
        rewrite_model: "called-literal-declaration-v1",
        introduced_locals,
        ledger,
    })
}

fn in_block(block: &mut Block, kept: &dyn Fn(usize) -> bool, ledger: &mut Ledger) {
    let mut index = 0;
    while index < block.0.len() {
        crate::functions::child_blocks(&block.0[index], &mut |child| in_block(child, kept, ledger));
        let mut found = Vec::new();
        match &mut block.0[index] {
            // Their conditions run again and again.
            Statement::While(_) | Statement::Repeat(_) => {}
            Statement::Call(call) => in_call(call, kept, &mut found),
            statement => {
                statement.visit_rvalues_mut(&mut |value| { in_value(value, kept, &mut found); true });
            }
        }
        let declared = found.len();
        for function in &found {
            ledger.record(function.as_assign().unwrap().left[0].as_local().unwrap(), Role::CalledFunction);
        }
        block.0.splice(index..index, found);
        index += declared + 1;
    }
}

fn in_value(value: &mut RValue, kept: &dyn Fn(usize) -> bool, found: &mut Vec<Statement>) {
    match value {
        RValue::Closure(_) => {}
        RValue::Call(call) | RValue::Select(Select::Call(call)) => in_call(call, kept, found),
        value => { value.visit_rvalues_mut(&mut |child| { in_value(child, kept, found); true }); }
    }
}

fn in_call(call: &mut Call, kept: &dyn Fn(usize) -> bool, found: &mut Vec<Statement>) {
    if let RValue::Closure(closure) = &*call.value
        && (call.rebuilt.is_some() || closure.function.lock().bytecode_proto_id.is_some_and(kept))
    {
        let function = RcLocal::default();
        let literal = std::mem::replace(&mut *call.value, function.clone().into());
        let mut declaration = Assign::new(vec![function.into()], vec![literal]);
        declaration.prefix = true;
        found.push(declaration.into());
    } else {
        in_value(&mut call.value, kept, found);
    }
    for argument in &mut call.arguments { in_value(argument, kept, found); }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Closure, Function, Global, Literal, Return};

    #[test]
    fn a_called_function_that_had_a_variable_is_declared() {
        for (kept, expected) in [(true, "local function fn"), (false, "(function()")] {
            let closure = Closure {
                node_origin: Default::default(),
                function: by_address::ByAddress(triomphe::Arc::new(parking_lot::Mutex::new(Function {
                    bytecode_proto_id: Some(3),
                    body: Block(vec![Return::new(vec![Literal::Number(1.0).into()]).into()]),
                    ..Default::default()
                }))),
                upvalues: Vec::new(),
            };
            let call = Call::new(closure.into(), vec![]);
            let mut body = Block(vec![Call::new(Global::from("print").into(), vec![call.into()]).into()]);
            let pass = name_called_literals(&mut body, &|id| kept && id == 3);
            assert_eq!(pass.map_or(0, |pass| pass.introduced_locals), usize::from(kept));
            assert_eq!(body.0.len(), 1 + usize::from(kept));
            if !kept { assert!(body.to_string().contains(expected), "{body}"); }
        }
    }
}
