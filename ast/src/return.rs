use std::fmt;

use crate::{LocalRw, RcLocal, Traverse, formatter::Formatter, has_side_effects};

use super::RValue;

#[derive(PartialEq, Clone, Default)]
pub struct Return {
    pub node_origin: crate::node_origins::Origin,
    pub site: ReturnSite,
    pub values: Vec<RValue>,
}

/// The RETURN a statement comes from: its address counted from one, zero for
/// a return no instruction stands for, and its first register. The compiler
/// emits one for each `return` of the source, so two sites are two statements,
/// in the order of their addresses. Copies of a statement share its site.
#[derive(Clone, Copy, Debug, Default)]
pub struct ReturnSite {
    pub address: u32,
    pub register: u8,
    /// Nothing follows it in the function.
    pub last: bool,
}

impl ReturnSite {
    /// Whether `self` and `other` are surely distinct statements.
    pub fn differs(self, other: Self) -> bool {
        self.address != 0 && other.address != 0 && self.address != other.address
    }

    /// Whether `self` surely stands before `other` in the source.
    pub fn precedes(self, other: Self) -> bool {
        self.differs(other) && self.address < other.address
    }
}

// A statement is the same wherever it stands.
impl PartialEq for ReturnSite {
    fn eq(&self, _: &Self) -> bool { true }
}

has_side_effects!(Return);

impl Return {
    pub fn new(values: Vec<RValue>) -> Self {
        Self { values, ..Default::default() }
    }
}

impl Traverse for Return {
    fn visit_rvalues<'a, F: FnMut(&'a crate::RValue) -> bool + ?Sized>(&'a self, visit: &mut F) -> bool {
        self.values.iter().all(visit)
    }

    fn visit_rvalues_mut<'a, F: FnMut(&'a mut crate::RValue) -> bool + ?Sized>(&'a mut self, visit: &mut F) -> bool {
        self.values.iter_mut().all(visit)
    }

    fn rvalues_mut(&mut self) -> Vec<&mut RValue> {
        self.values.iter_mut().collect()
    }

    fn rvalues(&self) -> Vec<&RValue> {
        self.values.iter().collect()
    }
}

impl LocalRw for Return {
    fn visit_local_reads<'a, F: FnMut(&'a RcLocal) -> bool + ?Sized>(&'a self, visit: &mut F) -> bool {
        self.values.iter().all(|value| value.visit_local_reads(visit))
    }

    fn values_read(&self) -> Vec<&RcLocal> {
        crate::local::collect_reads(self)
    }

    fn visit_local_reads_mut<'a, F: FnMut(&'a mut RcLocal) -> bool + ?Sized>(&'a mut self, visit: &mut F) -> bool {
        self.values.iter_mut().all(|value| value.visit_local_reads_mut(visit))
    }

    fn values_read_mut(&mut self) -> Vec<&mut RcLocal> {
        crate::local::collect_reads_mut(self)
    }
}

impl fmt::Display for Return {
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
        .format_return(self)
    }
}

crate::node_origins::semantic_debug!(Return; values);
