//! Validate every prototype, but count only reachable constructor sites.
//! Ordinary Luau puts children before their parent. Compute the expansion
//! in a single scan there. Forward edges go through an iterative graph walk.

use crate::{
    bytecode_validate::{Seen, set},
    deserializer::{self, constant::Constant, function::Function},
    engine::budget::Expansion,
    instruction::Instruction,
    op_code::OpCode::{LOP_DUPCLOSURE, LOP_NEWCLOSURE},
};

const CLOSURES: u128 = set(&[LOP_NEWCLOSURE, LOP_DUPCLOSURE]);

/// `seen`: what each of them has, if somebody looked.
pub(crate) fn validate_graph(functions: &[Function], main: usize, seen: &[Seen]) -> Result<Expansion, String> {
    let mut sizes = Vec::with_capacity(functions.len());
    for (index, f) in functions.iter().enumerate() {
        if f.functions.iter().all(|&id| id < index)
            && let Some(size) = measure(f, &sizes, seen.get(index).is_none_or(|seen| seen.any(CLOSURES)))
        {
            sizes.push(size);
        } else {
            let order = postorder(functions, main)?;
            sizes.resize(functions.len(), Expansion::default());
            for id in order {
                sizes[id] = measure(&functions[id], &sizes, true).ok_or_else(|| {
                    format!("malformed prototype graph: unresolved child of {id}")
                })?;
            }
            break;
        }
    }
    sizes.get(main).copied().ok_or_else(|| {
        format!(
            "malformed prototype graph: main prototype {main} is outside {} prototypes",
            functions.len()
        )
    })
}

fn measure(f: &Function, costs: &[Expansion], closures: bool) -> Option<Expansion> {
    let mut accumulated = Expansion {
        words: f.instructions.len(),
        instances: 1,
        depth: 1,
    };
    for instruction in f.instructions.iter().take(if closures { usize::MAX } else { 0 }) {
        let child = match *instruction {
            Instruction::AD {
                op_code: LOP_NEWCLOSURE,
                d,
                ..
            } => *f.functions.get(d as usize)?,
            Instruction::AD {
                op_code: LOP_DUPCLOSURE,
                d,
                ..
            } => {
                let Constant::Closure(child) = f.constants.get(d as usize)? else {
                    return None;
                };
                *child
            }
            _ => continue,
        };
        accumulated.include(*costs.get(child)?);
    }
    Some(accumulated)
}

fn postorder(
    functions: &[deserializer::function::Function],
    main: usize,
) -> Result<Vec<usize>, String> {
    if main >= functions.len() {
        return Err(format!(
            "malformed prototype graph: main prototype {main} is outside {} prototypes",
            functions.len()
        ));
    }

    // Build the graph from both the serialized child table and the closure
    // constructors that actually instantiate prototypes. DUPCLOSURE edges live
    // in Constant::Closure and are not represented by Function::functions.
    let mut adjacency = vec![Vec::new(); functions.len()];
    for (parent, function) in functions.iter().enumerate() {
        for &child in &function.functions {
            if child >= functions.len() {
                return Err(format!(
                    "malformed prototype graph: prototype {parent} references out-of-range child {child}"
                ));
            }
            adjacency[parent].push(child);
        }
        for instruction in &function.instructions {
            let crate::instruction::Instruction::AD { op_code, d, .. } = instruction else {
                continue;
            };
            if !matches!(
                op_code,
                crate::op_code::OpCode::LOP_NEWCLOSURE | crate::op_code::OpCode::LOP_DUPCLOSURE
            ) {
                continue;
            }
            let index = usize::try_from(*d).map_err(|_| {
                format!(
                    "malformed prototype graph: prototype {parent} has negative {op_code:?} index {d}"
                )
            })?;
            let child = match op_code {
                crate::op_code::OpCode::LOP_NEWCLOSURE => {
                    function.functions.get(index).ok_or_else(|| {
                        format!(
                            "malformed prototype graph: prototype {parent} NEWCLOSURE references out-of-range child-table index {index}"
                        )
                    })?;
                    // Every serialized child was already range-checked and
                    // added above. NEWCLOSURE validates the table slot but
                    // cannot add another graph edge; DUPCLOSURE still can.
                    continue;
                }
                crate::op_code::OpCode::LOP_DUPCLOSURE => match function.constants.get(index) {
                    Some(deserializer::constant::Constant::Closure(child)) => *child,
                    Some(_) => {
                        return Err(format!(
                            "malformed prototype graph: prototype {parent} DUPCLOSURE constant {index} is not a closure"
                        ));
                    }
                    None => {
                        return Err(format!(
                            "malformed prototype graph: prototype {parent} DUPCLOSURE references out-of-range constant {index}"
                        ));
                    }
                },
                _ => continue,
            };
            if child >= functions.len() {
                return Err(format!(
                    "malformed prototype graph: prototype {parent} closure constructor references out-of-range child {child}"
                ));
            }
            adjacency[parent].push(child);
        }
        adjacency[parent].sort_unstable();
        adjacency[parent].dedup();
    }

    // Validate every prototype, including unreachable ones, so malformed chunks
    // cannot become dangerous if a later pass changes traversal roots.
    let mut state = vec![0u8; functions.len()];
    let mut order = Vec::with_capacity(functions.len());
    for start in 0..functions.len() {
        if state[start] != 0 {
            continue;
        }
        state[start] = 1;
        let mut stack = vec![(start, 0usize)];
        while let Some((proto, next_child)) = stack.last_mut() {
            let children = &adjacency[*proto];
            if *next_child == children.len() {
                state[*proto] = 2;
                order.push(*proto);
                stack.pop();
                continue;
            }
            let parent = *proto;
            let child = children[*next_child];
            *next_child += 1;
            match state[child] {
                0 => {
                    state[child] = 1;
                    stack.push((child, 0));
                }
                1 => {
                    return Err(format!(
                        "malformed prototype graph: cycle from prototype {parent} to ancestor {child}"
                    ));
                }
                _ => {}
            }
        }
    }
    Ok(order)
}
