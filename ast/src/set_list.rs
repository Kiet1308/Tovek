use crate::{formatter, LocalRw, RValue, RcLocal, SideEffects, Traverse};

/// Where the decompile on this thread rebuilds inlined calls.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Calls {
    #[default]
    Everywhere,
    /// Not in list stores: a constructor whose items did not all fold into it
    /// can still be one whose items are locals made before.
    OutOfLists,
    /// Nowhere.
    Inlined,
}

thread_local! { static CALLS: std::cell::Cell<Calls> = const { std::cell::Cell::new(Calls::Everywhere) }; }

/// Restores what [`keep_calls_apart`] changed.
pub struct Apart(Calls);

impl Drop for Apart {
    fn drop(&mut self) {
        CALLS.set(self.0);
    }
}

/// Keeps rebuilt calls apart, until the result drops.
pub fn keep_calls_apart(calls: Calls) -> Apart {
    Apart(CALLS.replace(calls))
}

pub fn rebuilt_calls() -> Calls {
    CALLS.get()
}

/// Whether rebuilt calls stay out of `statement`, a list store.
pub(crate) fn kept_apart(statement: &crate::Statement) -> bool {
    matches!(statement, crate::Statement::SetList(_)) && CALLS.get() != Calls::Everywhere
}

#[derive(Clone, PartialEq)]
pub struct SetList {
    pub node_origin: crate::node_origins::Origin,
    pub object_local: RcLocal,
    pub index: usize,
    pub values: Vec<RValue>,
    pub tail: Option<RValue>,
}

impl SetList {
    pub fn new(
        object_local: RcLocal,
        index: usize,
        values: Vec<RValue>,
        tail: Option<RValue>,
    ) -> Self {
        Self {
            node_origin: Default::default(),
            object_local,
            index,
            values,
            tail,
        }
    }
}

impl LocalRw for SetList {
    fn visit_local_reads<'a, F: FnMut(&'a RcLocal) -> bool + ?Sized>(&'a self, visit: &mut F) -> bool {
        visit(&self.object_local)
            && self.values.iter().all(|value| value.visit_local_reads(visit))
            && self.tail.as_ref().is_none_or(|value| value.visit_local_reads(visit))
    }

    fn values_read(&self) -> Vec<&RcLocal> {
        crate::local::collect_reads(self)
    }

    fn visit_local_reads_mut<'a, F: FnMut(&'a mut RcLocal) -> bool + ?Sized>(&'a mut self, visit: &mut F) -> bool {
        visit(&mut self.object_local)
            && self.values.iter_mut().all(|value| value.visit_local_reads_mut(visit))
            && self.tail.as_mut().is_none_or(|value| value.visit_local_reads_mut(visit))
    }

    fn values_read_mut(&mut self) -> Vec<&mut RcLocal> {
        crate::local::collect_reads_mut(self)
    }
}

impl SideEffects for SetList {
    fn has_side_effects(&self) -> bool {
        self.values
            .iter()
            .chain(self.tail.as_ref())
            .any(|rvalue| rvalue.has_side_effects())
    }
}

impl Traverse for SetList {
    fn visit_rvalues<'a, F: FnMut(&'a crate::RValue) -> bool + ?Sized>(&'a self, visit: &mut F) -> bool {
        self.values.iter().chain(self.tail.iter()).all(visit)
    }

    fn visit_rvalues_mut<'a, F: FnMut(&'a mut crate::RValue) -> bool + ?Sized>(&'a mut self, visit: &mut F) -> bool {
        self.values.iter_mut().chain(self.tail.iter_mut()).all(visit)
    }

    fn rvalues(&self) -> Vec<&RValue> {
        self.values.iter().chain(self.tail.as_ref()).collect()
    }

    fn rvalues_mut(&mut self) -> Vec<&mut RValue> {
        self.values.iter_mut().chain(self.tail.as_mut()).collect()
    }
}

impl std::fmt::Display for SetList {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        // Evaluate every value before writing any slot. The explicit count is
        // essential: nil results must overwrite existing entries, and a tail
        // callback must still observe the table before the fixed-value stores.
        if let Some(tail) = &self.tail {
            let object_name = self.object_local.to_string();
            let values_name = if object_name == "_values" {
                "_values2"
            } else {
                "_values"
            };
            let key_name = if object_name == "_k" { "_k2" } else { "_k" };
            let mut arguments = self.values.clone();
            arguments.push(tail.clone());
            write!(
                f,
                "do local {values_name} = table.pack({}); for {key_name} = 1, {values_name}.n do {}[",
                formatter::format_arg_list(&arguments),
                self.object_local
            )?;
            if self.index > 1 {
                write!(f, "{} + ", self.index - 1)?;
            }
            return write!(f, "{key_name}] = {values_name}[{key_name}] end end");
        }
        if !self.values.is_empty() {
            for i in 0..self.values.len() {
                if i != 0 {
                    write!(f, ", ")?;
                }
                write!(f, "{}[{}]", self.object_local, self.index + i)?;
            }
            write!(f, " = {}", formatter::format_arg_list(&self.values))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_fallback_names_do_not_shadow_target_or_table_builtin() {
        for name in ["_values", "_k"] {
            let target = RcLocal::new(crate::Local::new(Some(name.into())));
            let list = SetList::new(target, 2, vec![], Some(crate::VarArg {}.into()));
            let output = list.to_string();
            assert!(!output.contains(&format!("local {name} =")), "{output}");
            assert!(!output.contains(&format!("for {name} =")), "{output}");
        }
        let target = RcLocal::new(crate::Local::new(Some("table".into())));
        let mut declaration = crate::Assign::new(vec![target.clone().into()], vec![
            crate::Table::default().into(),
        ]);
        declaration.prefix = true;
        let mut block = crate::Block(vec![
            declaration.into(),
            SetList::new(target.clone(), 1, vec![], Some(crate::VarArg {}.into())).into(),
        ]);
        crate::name_locals::name_locals(&mut block, true);
        assert_ne!(target.to_string(), "table");
        assert!(block.to_string().contains("table.pack(...)"));
    }
}

crate::node_origins::semantic_debug!(SetList; object_local,index,values,tail);
