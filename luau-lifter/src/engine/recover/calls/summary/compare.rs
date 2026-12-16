//! Inference projects a caller back into the helper's coordinate system.
//! Certification expands in the opposite direction and checks each effect
//! and each returned slot. Neither operation consults names or line numbers.

use super::{Atom, Demand, Operator, Projection, Snapshot, Summary, Token};

impl Token {
    pub(super) fn argument_effect(&self) -> bool {
        match self {
            Self::Invoke(Demand::One, inputs) => {
                matches!(inputs.first(), Some(Atom::Argument(_)))
                    && inputs
                        .iter()
                        .all(|a| !matches!(a, Atom::Event(_) | Atom::Snapshot(_)))
            }
            Self::Compute(Operator::Index, Atom::Argument(_), Some(key)) => {
                !matches!(key, Atom::Event(_) | Atom::Snapshot(_))
            }
            _ => false,
        }
    }
}

impl Summary {
    pub fn projection(&self, caller: &Self) -> Option<Projection> {
        if self.open == caller.open && self.results == caller.results {
            Some(Projection::All)
        } else if !caller.open && caller.results == 1 && (self.open || self.results > 1) {
            Some(Projection::First)
        } else {
            None
        }
    }

    /// A whole-body match has exactly one possible split: the caller's
    /// extra leading events have to be the argument evaluations.
    pub fn prefix<'a>(&self, caller: &'a Self) -> Option<&'a [Snapshot]> {
        let count = caller.tokens.len().checked_sub(self.tokens.len())?;
        caller.snapshots.get(..count)
    }

    /// Infer one simultaneous substitution, shared by every path. Unused
    /// parameters are unknown even when passing nil would produce similar text.
    pub fn solve(&self, caller: &Self, erased: impl Fn(u8) -> Option<Atom>) -> Option<Vec<Atom>> {
        let projection = self.projection(caller)?;
        let prefix = self.prefix(caller)?.len();
        let mut bindings = vec![None; self.parameters as usize];
        let mut bind = |formal: Atom, actual: Atom| -> Option<()> {
            // Compare in the helper's coordinates, separating results
            // produced before entry from references within the helper.
            let actual = match actual {
                Atom::Event(i) if usize::from(i) < prefix => Atom::Snapshot(i as u8),
                Atom::Event(i) => Atom::Event(i - prefix as u16),
                atom => atom,
            };
            match formal {
                Atom::Argument(i) if !matches!(actual, Atom::Event(_)) => {
                    let slot = bindings.get_mut(i as usize)?;
                    (*slot.get_or_insert(actual) == actual).then_some(())
                }
                _ => (formal == actual).then_some(()),
            }
        };
        for (pattern, actual) in self.tokens.iter().zip(&caller.tokens[prefix..]) {
            match (pattern, actual) {
                (Token::Compute(op, a, b), Token::Compute(other, x, y)) if op == other => {
                    bind(*a, *x)?;
                    match (b, y) {
                        (Some(b), Some(y)) => bind(*b, *y)?,
                        (None, None) => {}
                        _ => return None,
                    }
                }
                (
                    Token::Reduction {
                        operator,
                        counter_first,
                        args,
                    },
                    Token::Reduction {
                        operator: other,
                        counter_first: order,
                        args: inputs,
                    },
                ) if operator == other && counter_first == order => {
                    for (&formal, &actual) in args.iter().zip(inputs.iter()) {
                        bind(formal, actual)?;
                    }
                }
                (Token::Test(a), Token::Test(x)) => bind(*a, *x)?,
                (Token::Store(a, b, c), Token::Store(x, y, z)) => {
                    bind(*a, *x)?;
                    bind(*b, *y)?;
                    bind(*c, *z)?;
                }
                (Token::Import(..), _) if pattern == actual => (),
                (Token::Invoke(a, inputs), Token::Invoke(b, args))
                    if inputs.len() == args.len()
                        && (a == b
                            || (*a == Demand::Open
                                && *b == Demand::One
                                && projection == Projection::First)) =>
                {
                    for (&formal, &actual) in inputs.iter().zip(args) {
                        bind(formal, actual)?;
                    }
                }
                (Token::Method(a, inputs), Token::Method(b, args))
                    if a == b && inputs.len() == args.len() =>
                {
                    for (&formal, &actual) in inputs.iter().zip(args) {
                        bind(formal, actual)?;
                    }
                }
                (Token::Return(a), Token::Return(x))
                    if a.len() == x.len() || projection == Projection::First =>
                {
                    for (&a, &x) in a.iter().zip(x) {
                        bind(a, x)?;
                    }
                }
                (Token::Otherwise, Token::Otherwise) | (Token::End, Token::End) => {}
                _ => return None,
            }
        }
        bindings
            .into_iter()
            .enumerate()
            .map(|(i, value)| {
                value.or_else(|| {
                    if projection != Projection::First && prefix == 0 {
                        return None;
                    }
                    let arg = erased(i as u8)?;
                    (projection == Projection::First || matches!(arg, Atom::Snapshot(_)))
                        .then_some(arg)
                })
            })
            .collect()
    }

    /// Reconstruct the proposed helper expansion independently and compare
    /// the exact stream, rather than trusting the solver's partial matches.
    pub fn certifies(&self, args: &[Atom], caller: &Self) -> bool {
        let Some(prefix) = self.prefix(caller).map(|slots| slots.len()) else {
            return false;
        };
        if args.len() != self.parameters as usize
            || self.projection(caller).is_none()
            || !caller.replays_arguments(args, prefix)
            || args.iter().any(|a| {
                matches!(a, Atom::Event(_))
                    || matches!(a, Atom::Argument(i) if *i >= caller.parameters)
            })
        {
            return false;
        }
        // Independently expand in the caller's coordinates. Since each
        // argument effect is evaluated exactly once, references to one
        // parameter can reuse its event even in different branches.
        let substitute = |a: Atom| match a {
            Atom::Argument(i) => match args[i as usize] {
                Atom::Snapshot(j) => Atom::Event(u16::from(j)),
                value => value,
            },
            Atom::Event(i) => Atom::Event(i + prefix as u16),
            a => a,
        };
        self.tokens
            .iter()
            .zip(&caller.tokens[prefix..])
            .all(|(token, other)| match token {
                Token::Compute(op, a, b) => {
                    Token::Compute(*op, substitute(*a), b.map(substitute)) == *other
                }
                Token::Reduction { operator, counter_first, args } => matches!(other,
                    Token::Reduction { operator: actual, counter_first: order, args: inputs }
                    if operator == actual && counter_first == order
                        && args.iter().copied().map(substitute).eq(inputs.iter().copied())),
                Token::Test(a) => Token::Test(substitute(*a)) == *other,
                Token::Store(base,key,value)=> Token::Store(substitute(*base),substitute(*key),substitute(*value))==*other,
                Token::Invoke(demand, inputs) => {
                    let expected = if *demand == Demand::Open && self.open && !caller.open {
                        Demand::One
                    } else { *demand };
                    matches!(other,Token::Invoke(actual,values) if expected == *actual
                        && inputs.iter().copied().map(substitute).eq(values.iter().copied()))
                }
                Token::Method(name, inputs) => matches!(other, Token::Method(target, args)
                    if name == target && inputs.iter().copied().map(substitute).eq(args.iter().copied())),
                Token::Return(values) => matches!(other, Token::Return(outputs)
                if values.iter().take(usize::from(caller.results)).copied().map(substitute).eq(outputs.iter().copied())),
                other_token => other_token == other,
            })
    }
}

impl Summary {
    /// Each eager evaluation must appear once in the argument list, in
    /// bytecode order. A helper may read its parameter more than once, in
    /// reverse order, on one path only or not at all.
    pub fn replays_arguments(&self, args: &[Atom], prefix: usize) -> bool {
        prefix <= self.snapshots.len()
            && self
                .tokens
                .get(..prefix)
                .is_some_and(|tokens| tokens.iter().all(Token::argument_effect))
            && args
                .iter()
                .filter_map(|arg| match arg {
                    Atom::Snapshot(i) => Some(usize::from(*i)),
                    _ => None,
                })
                .eq(0..prefix)
    }

    pub fn argument_value(
        &self,
        index: u8,
        parameters: &[ast::RcLocal],
        strings: &[&[u8]],
    ) -> Option<ast::RValue> {
        let read = |a: &Atom| a.argument(parameters, strings);
        match self.tokens.get(index as usize)? {
            Token::Invoke(Demand::One, inputs) => {
                let (callee, actuals) = inputs.split_first()?;
                let call = ast::Call::new(
                    read(callee)?,
                    actuals.iter().map(read).collect::<Option<_>>()?,
                );
                Some(ast::RValue::Select(call.into()))
            }
            Token::Compute(Operator::Index, base, Some(key)) => {
                Some(ast::Index::new(read(base)?, read(key)?).into())
            }
            _ => None,
        }
    }
}
