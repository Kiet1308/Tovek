use parking_lot::Mutex;
use triomphe::Arc;

use crate::{LocalRw, RcLocal, SideEffects, Traverse, formatter::Formatter};

use super::{Block, RValue};

use std::fmt;

#[derive(Clone)]
pub struct If {
    pub node_origin: crate::node_origins::Origin,
    pub condition: RValue,
    pub then_block: Arc<Mutex<Block>>,
    pub else_block: Arc<Mutex<Block>>,
}

impl PartialEq for If {
    fn eq(&self, _other: &Self) -> bool {
        // TODO: compare block
        false
    }
}

impl If {
    /// A `do ... end` block: `if true then ... end` with no `else` runs its
    /// block once in a scope of its own, as `do` does.
    pub fn is_scope(&self) -> bool {
        matches!(self.condition, RValue::Literal(crate::Literal::Boolean(true))) && self.else_block.lock().is_empty()
    }

    pub fn new(condition: RValue, then_block: Block, else_block: Block) -> Self {
        Self {
            node_origin: Default::default(),
            condition,
            then_block: Arc::new(then_block.into()),
            else_block: Arc::new(else_block.into()),
        }
    }

    /// The same, of the branch `origin` comes from.
    pub fn from_branch(self, node_origin: crate::node_origins::Origin) -> Self {
        Self { node_origin, ..self }
    }
}

impl Traverse for If {
    fn visit_rvalues<'a, F: FnMut(&'a crate::RValue) -> bool + ?Sized>(&'a self, visit: &mut F) -> bool {
        visit(&self.condition)
    }

    fn visit_rvalues_mut<'a, F: FnMut(&'a mut crate::RValue) -> bool + ?Sized>(&'a mut self, visit: &mut F) -> bool {
        visit(&mut self.condition)
    }

    fn rvalues_mut(&mut self) -> Vec<&mut RValue> {
        vec![&mut self.condition]
    }

    fn rvalues(&self) -> Vec<&RValue> {
        vec![&self.condition]
    }
}

impl SideEffects for If {
    // TODO: side effects for blocks
    fn has_side_effects(&self) -> bool {
        true
    }
}

impl LocalRw for If {
    fn visit_local_reads<'a, F: FnMut(&'a RcLocal) -> bool + ?Sized>(&'a self, visit: &mut F) -> bool {
        self.condition.visit_local_reads(visit)
    }

    fn values_read(&self) -> Vec<&RcLocal> {
        crate::local::collect_reads(self)
    }

    fn visit_local_reads_mut<'a, F: FnMut(&'a mut RcLocal) -> bool + ?Sized>(&'a mut self, visit: &mut F) -> bool {
        self.condition.visit_local_reads_mut(visit)
    }

    fn values_read_mut(&mut self) -> Vec<&mut RcLocal> {
        crate::local::collect_reads_mut(self)
    }
}

impl fmt::Display for If {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        Formatter {
            indentation_level: 0,
            indentation_mode: Default::default(),
            output: f,
            colon_method_calls: Default::default(),
            position_query: None,
            closure_observer: None,
            emission_map: None,
            layout_budget: None,
            compact_annotations: false,
            inferred_calls: Default::default(),
            next_line: None,
        }
        .format_if(self)
    }
}

crate::node_origins::semantic_debug!(If; condition,then_block,else_block);
