//! Friendly spellings for constants the compiler folded out of a library.
//!
//! At `-O2` the Luau compiler turns `math.pi`, `math.huge` and `math.rad(90)`
//! into number constants, and with Roblox's vector options `Vector3.new(1, 2,
//! 3)` into a vector constant. It does so only while the script never writes
//! that global and never calls `getfenv`/`setfenv`. When the bytecode shows the
//! same holds for the whole chunk, the library spelling compiles back to the
//! identical constant under the compiler's own assumption, so it replaces the
//! raw value, which says little to a reader:
//!
//! ```lua
//! local angle = 3.141592653589793 * t     -->  local angle = math.pi * t
//! CFrame.Angles(0, 0.5235987755982988, 0) -->  CFrame.Angles(0, math.rad(30), 0)
//! local nearest = 1e999                   -->  local nearest = math.huge
//! part.Size = createVector(4, 1, 2)       -->  part.Size = Vector3.new(4, 1, 2)
//! ```
//!
//! The spelling reads the environment when it runs, which another script can
//! replace (`getfenv(f).math = ...`). So only bytecode from Roblox, whose
//! compiler is known to fold these, is spelled without being asked to
//! (`--assume-standard-libraries`), and not where the caller says that a
//! builtin may be replaced; the exact literal (`1e999`) stays otherwise.

use crate::{Binary, BinaryOperation, Block, Call, Global, Index, LValue, Literal, LocalRw, RValue, Statement, Traverse, Unary, UnaryOperation};

/// Libraries whose folded constants may be spelled through the library.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Libraries {
    /// `math.pi`, `math.huge` and `math.rad(30)`.
    pub math: bool,
    /// `Vector3.new(x, y, z)` for vector constants.
    pub vector3: bool,
}

impl Libraries {
    pub fn any(self) -> bool {
        self.math || self.vector3
    }
}

/// Rewrite folded constants in every function of the tree. A local that
/// already carries the library's name would shadow the global at some site,
/// so the library is left alone then.
pub fn spell_library_constants(body: &mut Block, mut libraries: Libraries) {
    if !libraries.any() {
        return;
    }
    let shadowed = |name: &str| {
        let mut found = false;
        visit_locals(body, &mut |local| {
            found |= local.0.lock().0.as_deref() == Some(name);
        });
        found
    };
    libraries.math &= !shadowed("math");
    libraries.vector3 &= !shadowed("Vector3");
    if libraries.any() {
        rewrite_block(body, libraries);
    }
}

fn library(name: &str, member: &str) -> RValue {
    Index::new(Global(name.as_bytes().to_vec()).into(), Literal::String(member.as_bytes().to_vec()).into()).into()
}

/// A number of half turns or degrees: `2 * math.pi`, `math.rad(30)`. An
/// `operand` of arithmetic is told in turns where that is short.
///
/// Each spelling is computed here as Luau folds it and has to give the number
/// bit for bit. One with seventeen digits that does by chance is not found.
fn angle(number: f64, operand: bool) -> Option<RValue> {
    use BinaryOperation::{Div, Mul};
    use std::f64::consts::PI;
    let pi = || library("math", "pi");
    let literal = |value: f64| RValue::from(Literal::Number(value));
    let turns = (number / PI).round();
    if (2.0..=100.0).contains(&turns.abs()) && turns * PI == number {
        return Some(Binary::new(literal(turns), pi(), Mul).into());
    }
    if operand && number == PI / 2.0 {
        return Some(Binary::new(pi(), literal(2.0), Div).into());
    }
    if operand && number == PI / 180.0 {
        return Some(Binary::new(pi(), literal(180.0), Div).into());
    }
    if number == 180.0 / PI {
        return Some(Binary::new(literal(180.0), pi(), Div).into());
    }
    let degrees = (number * (180.0 / PI) * 2.0).round() / 2.0;
    ((0.5..=720.0).contains(&degrees.abs()) && degrees * (PI / 180.0) == number)
        .then(|| Call::new(library("math", "rad"), vec![literal(degrees)]).into())
}

fn spelled(literal: &Literal, libraries: Libraries, operand: bool) -> Option<RValue> {
    let negate = |value: RValue| -> RValue { Unary::new(value, UnaryOperation::Negate).into() };
    match *literal {
        Literal::Number(number) if libraries.math => {
            let magnitude = if number == std::f64::consts::PI || number == -std::f64::consts::PI {
                library("math", "pi")
            } else if number.is_infinite() {
                library("math", "huge")
            } else {
                return angle(number, operand);
            };
            Some(if number.is_sign_negative() { negate(magnitude) } else { magnitude })
        }
        // A single-precision component is written in its shortest decimal
        // form, which the compiler narrows back to the same float.
        Literal::Vector(x, y, z) if libraries.vector3 => {
            let wide = [x, y, z].map(|c| if c.is_finite() { c.to_string().parse().unwrap_or(f64::from(c)) } else { f64::from(c) });
            Some(signed_vector3(wide, libraries))
        }
        Literal::VectorD(x, y, z) if libraries.vector3 => Some(signed_vector3([x, y, z], libraries)),
        _ => None,
    }
}

/// Every vector constant in `body` as `Vector3.new(x, y, z)` (single-precision
/// components in their shortest decimal form). When every component has its
/// sign bit set and one is `-0`, the constant prints as the negation the
/// compiler folded it from: `-Vector3.new(0, 10, 0)` is `(-0, -10, -0)`.
pub fn spell_vector3_constants(body: &mut Block) {
    rewrite_block(body, Libraries { math: false, vector3: true });
}

/// `Vector3.new(x, y, z)`, or `-Vector3.new(-x, -y, -z)` when every component
/// is negative or `-0` and one is `-0` (negation flips each sign bit, so the
/// folded constant is the same bit for bit).
fn signed_vector3(components: [f64; 3], libraries: Libraries) -> RValue {
    let component = |c: f64| spelled(&Literal::Number(c), libraries, false).unwrap_or_else(|| Literal::Number(c).into());
    let negated = components.iter().all(|c| c.is_sign_negative() && !c.is_nan())
        && components.iter().any(|c| *c == 0.0);
    if negated {
        let value = vector3(components.map(|c| component(-c)));
        return Unary::new(value, UnaryOperation::Negate).into();
    }
    vector3(components.map(component))
}

fn vector3(components: [RValue; 3]) -> RValue {
    Call::new(library("Vector3", "new"), components.into()).into()
}

fn rewrite_value(value: &mut RValue, libraries: Libraries) {
    rewrite_operand(value, libraries, false);
}

/// `operand`: of arithmetic, not a value on its own.
fn rewrite_operand(value: &mut RValue, libraries: Libraries, operand: bool) {
    if let RValue::Literal(literal) = value {
        if let Some(replacement) = spelled(literal, libraries, operand) {
            *value = replacement;
        }
        return;
    }
    if let RValue::Binary(binary) = value
        && !binary.operation.is_comparator()
        && !matches!(binary.operation, BinaryOperation::And | BinaryOperation::Or | BinaryOperation::Concat)
    {
        rewrite_operand(&mut binary.left, libraries, true);
        rewrite_operand(&mut binary.right, libraries, true);
        return;
    }
    if let RValue::Closure(closure) = value {
        rewrite_block(&mut closure.function.lock().body, libraries);
    }
    value.visit_rvalues_mut(&mut |child| {
        rewrite_value(child, libraries);
        true
    });
}

fn rewrite_block(block: &mut Block, libraries: Libraries) {
    for statement in &mut block.0 {
        statement.visit_rvalues_mut(&mut |value| {
            rewrite_value(value, libraries);
            true
        });
        statement.visit_lvalues_mut(&mut |target| {
            if let LValue::Index(index) = target {
                rewrite_value(&mut index.left, libraries);
                rewrite_value(&mut index.right, libraries);
            }
            true
        });
        for_each_child_block(statement, &mut |child| rewrite_block(child, libraries));
    }
}

fn visit_locals(block: &Block, visit: &mut impl FnMut(&crate::RcLocal)) {
    for statement in &block.0 {
        statement.visit_local_reads(&mut |local| { visit(local); true });
        statement.visit_local_writes(&mut |local| { visit(local); true });
        crate::inline_temps::collect_closures_in_statement(statement, &mut |closure| {
            let function = closure.function.lock();
            for parameter in &function.parameters {
                visit(parameter);
            }
            visit_locals(&function.body, visit);
        });
        for_each_child_block(statement, &mut |child| visit_locals(child, visit));
    }
}

fn for_each_child_block(statement: &Statement, f: &mut impl FnMut(&mut Block)) {
    match statement {
        Statement::If(r#if) => {
            f(&mut r#if.then_block.lock());
            f(&mut r#if.else_block.lock());
        }
        Statement::While(r#while) => f(&mut r#while.block.lock()),
        Statement::Repeat(repeat) => f(&mut repeat.block.lock()),
        Statement::NumericFor(numeric_for) => f(&mut numeric_for.block.lock()),
        Statement::GenericFor(generic_for) => f(&mut generic_for.block.lock()),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::{spell_library_constants, Libraries};
    use crate::{Assign, Block, LValue, Literal, Local, RValue, RcLocal, Return};

    fn spelled(values: Vec<RValue>, libraries: Libraries) -> String {
        let mut block = Block(vec![Return::new(values).into()]);
        spell_library_constants(&mut block, libraries);
        block.to_string()
    }

    const ALL: Libraries = Libraries { math: true, vector3: true };

    #[test]
    fn folded_library_constants_use_their_library() {
        let pi = std::f64::consts::PI;
        let values = vec![
            Literal::Number(pi).into(),
            Literal::Number(-pi).into(),
            Literal::Number(f64::INFINITY).into(),
            Literal::Number(f64::NEG_INFINITY).into(),
            Literal::Vector(0.1, f32::INFINITY, 2.0).into(),
            Literal::Number(2.0 * pi).into(),
        ];
        assert_eq!(
            spelled(values, ALL),
            "return math.pi, -math.pi, math.huge, -math.huge, Vector3.new(0.1, math.huge, 2), 2 * math.pi"
        );
    }

    #[test]
    fn angles_read_as_turns_or_degrees() {
        let pi = std::f64::consts::PI;
        let number = |value: f64| RValue::from(Literal::Number(value));
        let of = |value: f64| spelled(vec![number(value)], ALL);
        assert_eq!(of(pi / 2.0), "return math.rad(90)");
        assert_eq!(of(-10.0 * (pi / 180.0)), "return math.rad(-10)");
        assert_eq!(of(22.5 * (pi / 180.0)), "return math.rad(22.5)");
        assert_eq!(of(-6.0 * pi), "return -6 * math.pi");
        // One bit off is another number, and so are short ones.
        for other in [f64::from_bits((pi / 2.0).to_bits() + 1), 1.57, 0.5, 90.0, 1e-9] {
            assert_eq!(of(other), format!("return {}", crate::Literal::Number(other)));
        }
        // In arithmetic, beside another operand.
        let local = || RValue::Local(RcLocal::new(Local::new(Some("x".into()))));
        let times = |value: f64| spelled(vec![crate::Binary::new(local(), number(value), crate::BinaryOperation::Mul).into()], ALL);
        assert_eq!(times(pi / 2.0), "return x * (math.pi / 2)");
        assert_eq!(times(2.0 * pi), "return x * (2 * math.pi)");
        assert_eq!(times(180.0 / pi), "return x * (180 / math.pi)");
        assert_eq!(times(pi / 180.0), "return x * (math.pi / 180)");
        assert_eq!(times(pi / 4.0), "return x * math.rad(45)");
        let before = crate::Binary::new(number(2.0 * pi), local(), crate::BinaryOperation::Mul);
        assert_eq!(spelled(vec![before.into()], ALL), "return 2 * math.pi * x");
    }

    #[test]
    fn a_touched_library_keeps_exact_literals() {
        let values = vec![Literal::Number(std::f64::consts::PI).into(), Literal::Vector(1.0, 2.0, 3.0).into()];
        assert_eq!(spelled(values.clone(), Libraries::default()), "return 3.141592653589793, vector.create(1, 2, 3)");
        assert_eq!(spelled(values, Libraries { math: false, vector3: true }), "return 3.141592653589793, Vector3.new(1, 2, 3)");
    }

    #[test]
    fn a_local_named_like_the_library_keeps_exact_literals() {
        let math = RcLocal::new(Local::new(Some("math".into())));
        let mut declaration = Assign::new(vec![LValue::Local(math.clone())], vec![Literal::Nil.into()]);
        declaration.prefix = true;
        let mut block = Block(vec![declaration.into(), Return::new(vec![Literal::Number(std::f64::consts::PI).into()]).into()]);
        spell_library_constants(&mut block, ALL);
        assert!(block.to_string().ends_with("return 3.141592653589793"), "{block}");
    }
}
