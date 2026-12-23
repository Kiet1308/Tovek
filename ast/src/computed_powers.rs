//! `x ^ 3`, `x ^ 0.5` and `x ^ 2` as the bytecode computed them.
//!
//! POWK, of an exponent among the first 256 constants of its function, computes
//! the three as `x * x * x`, `sqrt(x)` and `x * x`. POW is `pow` itself, and so
//! is what Luau folds where it knows `x`. The two can round the last bit
//! differently, and `(-0) ^ 0.5` has another sign in each.
//!
//! The output may turn one into the other: a variable the source assigned again
//! has a name of its own here, which makes it a constant, and a function left
//! with fewer constants than the source had reaches them all.
//!
//! ```lua
//! b = (-(b / math.pi)) ^ 3       -->   local b_2 = -0.5039302255187422
//! n = n ^ 3                      -->   n = math.pow(n, 3)    (POW)
//! ```

use rustc_hash::{FxHashMap, FxHashSet};

use crate::{
    deinline::fold::{evaluate, PureHelpers, Value},
    inline_temps::{collect_usage, Usages},
    Binary, BinaryOperation, Block, Call, Global, Index, LValue, Literal, RValue, RcLocal, Statement, Traverse,
};

/// The exponents POWK has a way of its own for.
pub const EXPONENTS: [f64; 3] = [2.0, 3.0, 0.5];

struct Powers<'a> {
    usage: Usages,
    /// What Luau knows of the locals nothing assigns again.
    known: FxHashMap<RcLocal, Value>,
    /// The prototype and exponent of each POW Luau used for want of a constant.
    far: &'a FxHashSet<(usize, u64)>,
    /// `math` is the library's.
    library: bool,
}

/// `main`: the prototype of `body`.
pub fn keep_computed_powers(body: &mut Block, main: usize, far: &FxHashSet<(usize, u64)>, library: bool) {
    let mut powers = Powers { usage: collect_usage(body), known: FxHashMap::default(), far, library };
    powers.block(body, Some(main));
}

impl Powers<'_> {
    fn block(&mut self, block: &mut Block, function: Option<usize>) {
        for statement in &mut block.0 {
            statement.visit_rvalues_mut(&mut |value| { self.value(value, function); true });
            statement.visit_lvalues_mut(&mut |target| {
                if let LValue::Index(index) = target {
                    self.value(&mut index.left, function);
                    self.value(&mut index.right, function);
                }
                true
            });
            if let Statement::Assign(assign) = &*statement && assign.prefix {
                for (target, value) in assign.left.iter().zip(&assign.right) {
                    if let LValue::Local(local) = target
                        && self.usage.get(local).is_some_and(|usage| usage.writes == 1)
                        && let Some(value) = self.constant(value)
                    { self.known.insert(local.clone(), value); }
                }
            }
            crate::functions::child_blocks(statement, &mut |child| self.block(child, function));
        }
    }

    fn constant(&self, value: &RValue) -> Option<Value> {
        // A power inside is one both compute alike: the others are numbers by now.
        if let RValue::Binary(Binary { operation, left, right, .. }) = value
            && let Some(Value::Number(left)) = self.constant(left)
            && let Some(Value::Number(right)) = self.constant(right)
        {
            let literal = |number: f64| RValue::from(Literal::Number(number));
            return match operation {
                BinaryOperation::Pow => Value::of(&Literal::Number(left.powf(right))),
                _ => evaluate(&Binary::new(literal(left), literal(right), *operation).into(), &|_| None, &PureHelpers::default()),
            };
        }
        evaluate(value, &|local| self.known.get(local).cloned(), &PureHelpers::default())
    }

    fn value(&mut self, value: &mut RValue, function: Option<usize>) {
        if let RValue::Closure(closure) = value {
            let mut inner = closure.function.lock();
            let prototype = inner.bytecode_proto_id;
            self.block(&mut inner.body, prototype);
        }
        value.visit_rvalues_mut(&mut |child| { self.value(child, function); true });
        let RValue::Binary(Binary { operation: BinaryOperation::Pow, left, right, .. }) = &*value else { return };
        let RValue::Literal(Literal::Number(power)) = **right else { return };
        if !EXPONENTS.contains(&power) { return; }
        let pow = function.is_some_and(|function| self.far.contains(&(function, power.to_bits())));
        let replacement = match self.constant(left) {
            Some(Value::Number(_)) if pow => return,
            Some(Value::Number(base)) => {
                let computed = if power == 2.0 { base * base } else if power == 3.0 { base * base * base } else { base.sqrt() };
                let folded = base.powf(power);
                if computed.to_bits() == folded.to_bits() || computed.is_nan() && folded.is_nan() { return; }
                // `sqrt` of the negative infinity is no number, and its `pow` is the positive one.
                Literal::Number(if computed.is_nan() { f64::NAN.copysign(-1.0) } else { computed }).into()
            }
            // shortcut: `x ^ 2` stays, which rounds differently once in two thousand.
            _ if pow && self.library && power != 2.0 => Call::new(
                Index::new(Global::from("math").into(), Literal::String(b"pow".to_vec()).into()).into(),
                vec![(**left).clone(), (**right).clone()]).into(),
            _ => return,
        };
        *value = replacement;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Assign, Local, Return};

    #[test]
    fn a_power_is_computed_as_its_instruction_did() {
        let number = |value: f64| RValue::from(Literal::Number(value));
        let power = |base: RValue, power: f64| RValue::from(Binary::new(base, number(power), BinaryOperation::Pow));
        for (pow, expected) in [
            (false, "local base = -0\nreturn -0, 2 ^ 3, 5 ^ 2, 1.5625e-14, x ^ 3, x ^ 7, (0 / 0), (-1) ^ 0.5"),
            (true, "local base = -0\nreturn base ^ 0.5, 2 ^ 3, 5 ^ 2, (0.005 ^ 2) ^ 3, math.pow(x, 3), x ^ 7, (-1e999) ^ 0.5, (-1) ^ 0.5"),
        ] {
            let base = RcLocal::new(Local::new(Some("base".into())));
            let unknown = || RValue::from(Global::from("x"));
            let mut declared = Assign::new(vec![base.clone().into()], vec![number(-0.0)]);
            declared.prefix = true;
            let mut body = Block(vec![
                declared.into(),
                Return::new(vec![power(base.into(), 0.5), power(number(2.0), 3.0), power(number(5.0), 2.0),
                    power(power(number(0.005), 2.0), 3.0), power(unknown(), 3.0), power(unknown(), 7.0),
                    power(number(f64::NEG_INFINITY), 0.5), power(number(-1.0), 0.5)]).into(),
            ]);
            let far = if pow { EXPONENTS.iter().map(|power| (4, power.to_bits())).collect() } else { FxHashSet::default() };
            keep_computed_powers(&mut body, 4, &far, true);
            assert_eq!(body.to_string(), expected);
        }
    }
}
