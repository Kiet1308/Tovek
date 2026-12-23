//! Classes, and the calls that make their objects.

use super::*;

/// What is printed in place of the name of a class.
#[derive(Clone, Copy)]
pub(super) struct Called {
    local: Local,
    role: Role,
}

impl<const SEEN: bool> Printer<'_, SEEN> {
    /// `local class name ... end`.
    pub(super) fn declare_class(&mut self, local: Local, class: u32) -> Print {
        let of = self.tree.classes[class as usize];
        let own = self.name(local) == self.text_of(of.name);
        // All of the script sees one of the first kind.
        if self.tree.first_classes {
            self.class(class, own.then_some(Called { local, role: Role::Declaration }))?;
            if own {
                return Ok(());
            }
            self.line_break()?;
            self.indent();
        }
        self.put("local ");
        if own {
            return self.class(class, Some(Called { local, role: Role::Declaration }));
        }
        self.local(local, Role::Declaration);
        if self.tree.first_classes {
            self.put(" = ");
            self.plain(of.name);
            return Ok(());
        }
        self.line_break()?;
        self.indent();
        self.apart(class, |p| {
            p.local(local, Role::Target);
            Ok(())
        })
    }

    pub(super) fn export_class(&mut self, local: Local, class: u32) -> Print {
        self.put("export ");
        self.class(class, Some(Called { local, role: Role::Declaration }))
    }

    /// `class name ... end`, which stores into what is called so.
    pub(super) fn store_class(&mut self, target: Id, class: u32) -> Print {
        let name = self.text_of(self.tree.classes[class as usize].name);
        match self.tree.expr(target) {
            Expr::Local(local) if self.name(local) == name => self.class(class, Some(Called { local, role: Role::Target })),
            Expr::Global(global) if self.text_of(global) == name => self.class(class, None),
            _ => self.apart(class, |p| p.target(target)),
        }
    }

    /// The class goes to something that is not called like it.
    fn apart(&mut self, class: u32, target: impl Fn(&mut Self) -> Print) -> Print {
        self.put("do");
        self.line_break()?;
        self.at.level += 1;
        self.indent();
        self.put("local ");
        self.class(class, None)?;
        self.line_break()?;
        self.indent();
        target(self)?;
        self.put(" = ");
        self.plain(self.tree.classes[class as usize].name);
        self.at.level -= 1;
        self.line_break()?;
        self.indent();
        self.put("end");
        Ok(())
    }

    /// From the word `class` to its `end`.
    pub(super) fn class(&mut self, class: u32, called: Option<Called>) -> Print {
        let Class { name, open, base, members } = self.tree.classes[class as usize];
        self.put(if open { "open class " } else { "class " });
        match called {
            Some(Called { local, role }) => self.local(local, role),
            None => self.plain(name),
        }
        if base != NONE {
            self.put(" extends ");
            self.value(base)?;
        }
        let members = &self.tree.members[members.range()];
        self.line_break()?;
        let next = std::mem::take(&mut self.at.next);
        self.at.level += 1;
        for (at, member) in members.iter().enumerate() {
            // A method stands apart from what is above it.
            if at != 0 && member.method != NONE {
                self.newline();
            }
            self.indent();
            self.member(member)?;
            self.line_break()?;
        }
        self.at.level -= 1;
        self.at.next = next;
        self.indent();
        self.put("end");
        Ok(())
    }

    fn member(&mut self, member: &Member) -> Print {
        if member.method == NONE {
            self.put(if member.private { "private " } else { "public " });
            self.plain(member.name);
            return Ok(());
        }
        let Expr::Function(id) = self.tree.expr(member.method) else { unreachable!("a method") };
        let function = &self.tree.functions[id.index()];
        if member.private {
            self.put("private ");
        }
        let start = self.out.len();
        self.put("function ");
        let name = self.out.len();
        self.plain(member.name);
        let name = name..self.out.len();
        self.byte(b'(');
        self.parameters(function, 0)?;
        self.at.site.helper = function.restored;
        self.body(function)?;
        self.seen(What::Function { function: id, kind: Kind::Method, name }, start);
        Ok(())
    }

    /// `f { ... }`.
    pub(super) fn construct(&mut self, call: Id, table: Id, items: List) -> Print {
        let Expr::Call { callee, marks, .. } = self.tree.expr(call) else { unreachable!("a call") };
        self.grouped(marks.grouped || self.prefix_groups(callee), callee)?;
        self.byte(b' ');
        self.table(table, items)
    }
}
