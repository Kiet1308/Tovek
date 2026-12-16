//! Necessary conditions for reaching an exact closed-helper match.
//!
//! The helper side records a superset over all instruction paths, including
//! branches specialized away by an omitted argument. The site side records
//! only operations that remain on its evaluated paths. No token, constant,
//! or binding substitution is inferred by this filter.

use super::summary::{Operator, Summary, Token};
use crate::{deserializer::function::Function, instruction::Instruction, op_code::OpCode::*};

const IMPORT: u32 = 1 << 27;
const STORE: u32 = 1 << 26;
const VOID: u16 = 1 << 9;
const INVOKE: u32 = 1 << 28;
const TEST: u32 = 1 << 29;
const METHOD: u32 = 1 << 30;
const REDUCTION: u32 = 1 << 31;

#[derive(Clone, Copy, Default, Debug)]
pub(super) struct Shape {
    effects: u32,
    // Bit 0 denotes open results. Fixed counts use bits 1 to 8, bit 9 is void.
    returns: u16,
}

impl Shape {
    pub fn offered(f: &Function) -> Self {
        let mut shape = Self::default();
        for &instruction in &f.instructions {
            if let Instruction::BC {
                op_code: LOP_RETURN,
                b,
                ..
            } = instruction
            {
                match b {
                    0 => shape.returns |= 1,
                    1 => shape.returns |= VOID,
                    2..=9 => shape.returns |= 1 << (b - 1),
                    _ => (),
                }
            }
            shape.effects |= match super::super::super::ir::opcode(instruction) {
                LOP_JUMPIF | LOP_JUMPIFNOT => TEST,
                LOP_JUMPIFEQ | LOP_JUMPIFNOTEQ => TEST | (1 << Operator::Equal as u8),
                LOP_JUMPIFLE | LOP_JUMPIFNOTLE => TEST | (1 << Operator::LessEqual as u8),
                LOP_JUMPIFLT | LOP_JUMPIFNOTLT => TEST | (1 << Operator::Less as u8),
                LOP_NAMECALL => METHOD,
                LOP_GETIMPORT => IMPORT,
                LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN => STORE,
                LOP_CALL | LOP_CALLFB => INVOKE,
                LOP_FORNPREP => REDUCTION,
                LOP_GETTABLE | LOP_GETTABLEKS | LOP_GETTABLEN => 1 << Operator::Index as u8,
                LOP_CONCAT => 1 << Operator::Concat as u8,
                LOP_MINUS => 1 << Operator::Minus as u8,
                LOP_NOT => 1 << Operator::Not as u8,
                LOP_LENGTH => 1 << Operator::Length as u8,
                code => Operator::binary(code).map_or(0, |op| 1 << op as u8),
            };
        }
        shape
    }

    pub fn required(site: &Summary) -> Self {
        // The leading calls might be arguments. Requiring them in the
        // helper would exclude valid matches before solving the boundary.
        let effects = site.tokens[site.snapshots.len()..]
            .iter()
            .fold(0, |mask, token| {
                mask | match token {
                    Token::Compute(op, ..) => 1 << *op as u8,
                    Token::Reduction { operator, .. } => REDUCTION | (1 << *operator as u8),
                    Token::Test(_) => TEST,
                    Token::Method(..) => METHOD,
                    Token::Import(..) => IMPORT,
                    Token::Store(..) => STORE,
                    Token::Invoke(..) => INVOKE,
                    _ => 0,
                }
            });
        let width = site.width();
        let returns = if site.open {
            1
        } else if width == 0 {
            VOID
        } else if width == 1 {
            // Scalar adjustment can project the first element of any pack.
            (1 << 9) - 1
        } else if width >= 4 && site.tuple().is_some() {
            // Two or more fixed sub-tuples may cover the pack. Reserve
            // at least two positions for the rest of such a cover.
            (1 << width) | (((1 << (width - 1)) - 1) & !3)
        } else {
            1 << width
        };
        Self { effects, returns }
    }

    pub fn permits(self, request: Self) -> bool {
        self.returns & request.returns != 0 && self.effects & request.effects == request.effects
    }
}
