//! Classes in bytecode. NEWCLASS makes one from a shape, and a closure and a
//! NEWCLASSMEMBER follow for each method: one declaration of the source, in one
//! straight line. Whatever does not stand like that was not written by Luau.
//!
//! A private member has a number and no name. The code reaches it through an
//! upvalue with its class, which the source does not show. [`lower`] takes both
//! out: private members get strings of their own behind those of the chunk, and
//! reading, storing and calling them is what it is for any field. So nothing
//! behind it has to know of them, and a script without classes pays nothing.

use rustc_hash::FxHashMap;

use crate::{
    deserializer::{
        chunk::{Chunk, Class},
        constant::{ClassShape, Constant},
        function::Function,
    },
    engine::is_name,
    instruction::Word,
    op_code::OpCode::*,
};

/// Bits of the AUX word of GETPRIVATEFIELD.
const METHOD: usize = 1 << 8;
pub(crate) const NAMECALL: usize = 1 << 9;

/// Added to the kind of a CAPTURE that hands on a class for its private members
/// alone.
pub(crate) const HIDDEN: u8 = 4;

/// What NEWCLASS has for a superclass if there is none.
pub(crate) const NO_BASE: u8 = u8::MAX;

/// No scripts have so many. Each takes an entry of a table.
const MOST_PRIVATE: usize = 1 << 20;

/// The words that give a class one method.
#[derive(Clone, Copy)]
pub(crate) struct Method {
    /// Constants the closure takes are loaded in front of it.
    pub first: usize,
    /// NEWCLOSURE or DUPCLOSURE, the captures behind it.
    pub closure: usize,
    /// The NEWCLASSMEMBER.
    pub member: usize,
}

/// The methods of the class that the NEWCLASS at `pc` makes.
pub(crate) fn methods(code: &[Word], pc: usize) -> impl Iterator<Item = Method> {
    let class = code[pc].a;
    let mut next = pc + 2;
    std::iter::from_fn(move || {
        let word = |at: usize| code.get(at).copied();
        let first = next;
        let mut closure = first;
        while let Some(load) = word(closure)
            && matches!(load.code, LOP_LOADNIL | LOP_LOADB | LOP_LOADN | LOP_LOADK | LOP_LOADKX)
            && load.a != class
            && (load.code != LOP_LOADB || load.c == 0)
        {
            closure += 1 + usize::from(load.code.has_aux());
        }
        let made = word(closure).filter(|word| matches!(word.code, LOP_NEWCLOSURE | LOP_DUPCLOSURE))?;
        let mut member = closure + 1;
        while word(member)?.code == LOP_CAPTURE {
            member += 1;
        }
        word(member).filter(|word| word.code == LOP_NEWCLASSMEMBER && word.a == class && word.c == made.a && made.a != class)?;
        next = member + 2;
        Some(Method { first, closure, member })
    })
}

/// The word behind the declaration that begins at `pc`, which has to have all
/// that its shape says, in that order, and nothing else.
pub(crate) fn declaration(chunk: &Chunk, function: &Function, pc: usize) -> Result<usize, &'static str> {
    let code = &function.instructions[..];
    let Word { a, b, c, aux, .. } = code[pc];
    let register = |reg: u8| reg < function.max_stack_size;
    // The VM writes the class before it reads the superclass.
    if !register(a) || b != NO_BASE && !register(b) || a == b || c > 1 {
        return Err("a class of no form Luau has");
    }
    let Some(Constant::ClassShape(shape)) = function.constants.get(aux as usize) else {
        return Err("a class without a shape");
    };
    // The loader makes constants in order.
    let name = |at: usize| match function.constants.get(at) {
        Some(&Constant::String(name)) if at < aux as usize => name.checked_sub(1).and_then(|at| chunk.string_table.get(at)).copied(),
        _ => None,
    };
    let spelled = |at: usize, wanted: &dyn Fn(&[u8]) -> bool| {
        name(at).filter(|name| is_name(name) && wanted(name)).ok_or("a class with a name no source spells")
    };
    spelled(shape.name, &|_| true)?;
    let private = |name: &[u8]| !chunk.first_classes && name.starts_with(b"_") && !name.starts_with(b"__");
    let mut names = Vec::with_capacity(shape.fields.len() + shape.methods.len());
    for &field in &shape.fields {
        names.push(spelled(field, &|name| !private(name) && !name.starts_with(b"__"))?);
    }
    for &method in &shape.methods {
        names.push(spelled(method, &|name| !private(name) && (!name.starts_with(b"__") || METAMETHODS.contains(&name)))?);
    }
    names.sort_unstable();
    if names.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err("a class with two members of one name");
    }
    let (mut public, mut hidden) = (&shape.methods[..], 0..u32::from(shape.private_methods));
    let mut end = pc + 2;
    for Method { member, .. } in methods(code, pc) {
        let Word { b, aux, .. } = code[member];
        let next = match b {
            0 => public.split_off_first().map(|&at| at as u32),
            1 => hidden.next(),
            _ => None,
        };
        if next != Some(aux) {
            return Err("a class whose methods are not those of its shape");
        }
        end = member + 2;
    }
    // Every class has these, written or not.
    let given: &[&[u8]] = if chunk.first_classes { &[b"new", b"__init"] } else { &[b"__init"] };
    let rest = public.iter().map(|&at| name(at));
    if !hidden.is_empty() || !(0..2).any(|written| rest.clone().eq(given[..given.len() - written].iter().map(|&name| Some(name)))) {
        return Err("a class without some of its methods");
    }
    Ok(end)
}

/// Whether every class of a chunk has the methods its shape says.
pub(crate) fn are_declared(chunk: &Chunk) -> bool {
    chunk.functions.iter().all(|function| {
        let mut classes = starts(&function.instructions).filter(|&pc| function.instructions[pc].code == LOP_NEWCLASS);
        classes.all(|pc| declaration(chunk, function, pc).is_ok())
    })
}

/// The names with two underscores that a method can have.
#[rustfmt::skip]
const METAMETHODS: [&[u8]; 17] = [
    b"__init", b"__call", b"__concat", b"__unm", b"__add", b"__sub", b"__mul", b"__div", b"__mod", b"__pow",
    b"__tostring", b"__eq", b"__lt", b"__le", b"__iter", b"__len", b"__idiv",
];

/// The classes of a chunk while [`lower`] looks at it.
struct Finder<'c> {
    functions: &'c [Function<'c>],
    main: usize,
    declared: Vec<Declared>,
    classes: Vec<Class>,
    /// By function: the class it is a method of.
    method_of: Vec<Option<usize>>,
    /// By function: the first one that makes it.
    home: Vec<Option<usize>>,
    /// By function: where its upvalues begin in the three below.
    slots: Vec<usize>,
    /// By upvalue: something reads it as a variable.
    read: Vec<bool>,
    /// By upvalue: a class whose methods took it, wherever its function is made.
    class_in: Vec<Option<Owner>>,
    /// By upvalue: some place was looked at.
    given: Vec<bool>,
}

struct Declared {
    home: usize,
    pc: usize,
    class: usize,
}

/// Takes out of a chunk what the source does not show of its classes. The chunk
/// is valid otherwise.
pub(crate) fn lower(chunk: &mut Chunk) -> Result<(), String> {
    for (id, function) in chunk.functions.iter_mut().enumerate() {
        load_first(function).map_err(|what| format!("prototype {id}: {what}"))?;
    }
    let mut finder = Finder::new(&chunk.functions, chunk.main)?;
    finder.find()?;
    finder.follow();
    let Finder { declared, mut classes, slots, read, class_in, .. } = finder;
    let hidden: Vec<bool> = read.iter().zip(&class_in).map(|(read, class)| !read && class.is_some()).collect();
    for Declared { home, pc, class } in declared {
        let function = &mut chunk.functions[home];
        let shape = function.instructions[pc].aux as usize;
        if let Constant::ClassShape(shape) = &mut function.constants[shape] {
            shape.class = class;
        }
    }
    let mut gone = Gone::default();
    for id in 0..chunk.functions.len() {
        let children: Vec<_> = closures(&chunk.functions[id]).collect();
        let function = &mut chunk.functions[id];
        for (pc, child) in children {
            let slots = slots[child]..slots[child + 1];
            for (word, _) in function.instructions[pc + 1..].iter_mut().zip(&hidden[slots]).filter(|(_, hidden)| **hidden) {
                word.a |= HIDDEN;
            }
        }
        let class = |slot: u8| Some(slots[id] + usize::from(slot)).filter(|&slot| hidden[slot]).and_then(|slot| class_in[slot]);
        name_members(function, chunk.string_table.len(), |slot, method, number| match class(slot)? {
            Owner::Class(class) => classes[class].member(method, number),
            Owner::Gone(slot) => Some(gone.member(&mut classes, slot, method, number)),
        })
        .map_err(|pc| format!("prototype {id}, pc {pc}: a private member outside of its class"))?;
    }
    chunk.classes = classes;
    Ok(())
}

/// The words operations start at.
fn starts(code: &[Word]) -> impl Iterator<Item = usize> {
    let mut next = 0;
    std::iter::from_fn(move || {
        let pc = next;
        next += 1 + usize::from(code.get(pc)?.code.has_aux());
        Some(pc)
    })
}

/// The closures a function makes: the word and the function.
fn closures(function: &Function) -> impl Iterator<Item = (usize, usize)> {
    starts(&function.instructions).filter_map(|pc| Some((pc, closure(function, pc)?)))
}

/// The function a word makes a closure of.
fn closure(function: &Function, pc: usize) -> Option<usize> {
    let word = function.instructions[pc];
    match word.code {
        LOP_NEWCLOSURE => Some(function.functions[word.d() as usize]),
        LOP_DUPCLOSURE => match function.constants[word.d() as usize] {
            Constant::Closure(child) => Some(child),
            _ => None,
        },
        _ => None,
    }
}

/// Whose the private members are that code reaches through an upvalue.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Owner {
    Class(usize),
    /// Those of a class in code that is gone. Its methods are still there, and
    /// nothing makes the one that has this upvalue.
    Gone(usize),
}

impl Class {
    /// The place of a private member among all of the chunk.
    fn member(&self, method: bool, number: usize) -> Option<usize> {
        let (first, count) = if method { (self.private_fields, self.private_methods) } else { (0, self.private_fields) };
        (number < usize::from(count)).then_some(self.private + usize::from(first) + number)
    }
}

/// Members of classes that are gone, known by their use alone: by the upvalue,
/// whether it is a method, and its number. Each stands as a class of its own.
#[derive(Default)]
struct Gone(FxHashMap<(usize, bool, usize), usize>, FxHashMap<usize, usize>);

impl Gone {
    fn member(&mut self, classes: &mut Vec<Class>, slot: usize, method: bool, number: usize) -> usize {
        *self.0.entry((slot, method, number)).or_insert_with(|| {
            let private = classes.last().map_or(0, |last| last.private + usize::from(last.private_fields) + usize::from(last.private_methods));
            // No two of one class are called the same.
            let around = self.1.get(&slot).copied();
            self.1.entry(slot).or_insert(classes.len());
            classes.push(Class { around, private, private_fields: u8::from(!method), private_methods: u8::from(method) });
            private
        })
    }
}

/// Reads, stores and calls of private members, as those of any field. `member`:
/// the place of one among all of the chunk.
fn name_members(
    function: &mut Function,
    strings: usize,
    mut member: impl FnMut(u8, bool, usize) -> Option<usize>,
) -> Result<(), usize> {
    let mut known = FxHashMap::default();
    for pc in 0..function.instructions.len() {
        let Word { code: code @ (LOP_GETPRIVATEFIELD | LOP_SETPRIVATEFIELD), c, aux, .. } = function.instructions[pc] else { continue };
        let (number, flags) = (aux as usize & 0xff, aux as usize);
        let text = strings + member(c, flags & METHOD != 0, number).ok_or(pc)?;
        let constants = &mut function.constants;
        let aux = *known.entry(text).or_insert_with(|| {
            // Counted from one.
            constants.push(Constant::String(text + 1));
            constants.len() as u32 - 1
        });
        let code = match code {
            LOP_SETPRIVATEFIELD => LOP_SETTABLEKS,
            _ if flags & NAMECALL != 0 => LOP_NAMECALL,
            _ => LOP_GETTABLEKS,
        };
        function.instructions[pc] = Word { code, aux, ..function.instructions[pc] };
    }
    Ok(())
}

/// A constant that a method takes from a function Luau copied is loaded in front
/// of the closure, amid the class. Nothing sees it before: it goes in front of
/// the class, into a register of its own.
fn load_first(function: &mut Function) -> Result<(), &'static str> {
    let mut next = 0;
    while next < function.instructions.len() {
        let pc = next;
        let word = function.instructions[pc];
        next += 1 + usize::from(word.code.has_aux());
        if word.code != LOP_NEWCLASS {
            continue;
        }
        let methods: Vec<_> = methods(&function.instructions, pc).collect();
        let end = methods.last().map_or(pc + 2, |last| last.member + 2);
        // It is recorded from where its register was taken: what it extends, and
        // the table of a module, are made after that.
        for local in function.debug_locals.iter_mut().filter(|local| {
            local.register == word.a && (local.start_pc..local.end_pc.max(local.start_pc + 1)).contains(&pc)
        }) {
            // As any other variable: from behind what makes it.
            local.start_pc = end.min(local.end_pc);
        }
        next = end;
        if methods.iter().all(|method| method.first == method.closure) {
            continue;
        }
        let (mut loads, mut rest) = (Vec::new(), function.instructions[pc..pc + 2].to_vec());
        for Method { first, closure, member } in methods {
            let mut taken = function.instructions[closure..member + 2].to_vec();
            let mut at = first;
            while at < closure {
                let words = 1 + usize::from(function.instructions[at].code.has_aux());
                let from = function.instructions[at].a;
                let to = function.max_stack_size;
                function.max_stack_size = to.checked_add(1).ok_or("a class with too many constants")?;
                function.instructions[at].a = to;
                for word in taken.iter_mut().filter(|word| (word.code, word.a, word.b) == (LOP_CAPTURE, 0, from)) {
                    word.b = to;
                }
                loads.extend_from_slice(&function.instructions[at..at + words]);
                at += words;
            }
            rest.append(&mut taken);
        }
        loads.append(&mut rest);
        function.instructions[pc..end].copy_from_slice(&loads);
    }
    Ok(())
}

impl<'c> Finder<'c> {
    fn new(functions: &'c [Function<'c>], main: usize) -> Result<Self, String> {
        let mut home = vec![None; functions.len()];
        let mut slots = vec![0];
        for (id, function) in functions.iter().enumerate() {
            slots.push(slots[id] + usize::from(function.num_upvalues));
            for (_, child) in closures(function) {
                // Luau writes a function behind those inside it.
                if child >= id {
                    return Err(format!("prototype {id}: classes among functions out of order"));
                }
                home[child].get_or_insert(id);
            }
        }
        let count = slots[functions.len()];
        Ok(Self {
            functions,
            main,
            declared: Vec::new(),
            classes: Vec::new(),
            method_of: vec![None; functions.len()],
            home,
            slots,
            read: vec![false; count],
            class_in: vec![None; count],
            given: vec![false; count],
        })
    }

    /// Every declaration, and which of them are copies of one class.
    fn find(&mut self) -> Result<(), String> {
        let mut private = 0;
        for (id, function) in self.functions.iter().enumerate() {
            let code = &function.instructions;
            let mut shapes = Vec::new();
            for pc in starts(code) {
                let Word { code: LOP_NEWCLASS, aux: shape, .. } = code[pc] else { continue };
                let Constant::ClassShape(shape_of) = &function.constants[shape as usize] else { unreachable!("the input was checked") };
                let ClassShape { private_fields, private_methods, .. } = **shape_of;
                shapes.push(shape);
                let made: Vec<_> = methods(code, pc).filter_map(|method| closure(function, method.closure)).collect();
                let class = made.iter().find_map(|&child| self.method_of[child]).unwrap_or_else(|| {
                    self.classes.push(Class { around: None, private, private_fields, private_methods });
                    private += usize::from(private_fields) + usize::from(private_methods);
                    self.classes.len() - 1
                });
                let known = self.classes[class];
                let same = (known.private_fields, known.private_methods) == (private_fields, private_methods)
                    && made.iter().all(|&child| *self.method_of[child].get_or_insert(class) == class);
                if !same || private > MOST_PRIVATE {
                    return Err(format!("prototype {id}, pc {pc}: classes that share a method"));
                }
                self.declared.push(Declared { home: id, pc, class });
            }
            shapes.sort_unstable();
            if shapes.windows(2).any(|pair| pair[0] == pair[1]) {
                return Err(format!("prototype {id}: two classes that are one"));
            }
        }
        for &Declared { home, class, .. } in self.declared.iter().rev() {
            let mut at = Some(home);
            while let Some(id) = at.filter(|&id| self.method_of[id].is_none()) {
                at = self.home[id];
            }
            self.classes[class].around = at.and_then(|id| self.method_of[id]);
        }
        Ok(())
    }

    /// Which upvalues are a class for its private members alone.
    fn follow(&mut self) {
        let functions = self.functions;
        for (id, function) in functions.iter().enumerate() {
            for word in &function.instructions {
                if let Word { code: LOP_GETUPVAL | LOP_SETUPVAL, b, .. } = *word {
                    self.read[self.slots[id] + usize::from(b)] = true;
                }
            }
            for (pc, child) in closures(function) {
                for (slot, word) in (self.slots[child]..self.slots[child + 1]).zip(&function.instructions[pc + 1..]) {
                    if let Word { a: 2, b, .. } = *word {
                        self.read[self.slots[id] + usize::from(b)] |= self.read[slot];
                    }
                }
            }
        }
        for (id, function) in functions.iter().enumerate().rev() {
            if self.home[id].is_none() && id != self.main {
                (self.slots[id]..self.slots[id + 1]).for_each(|slot| self.class_in[slot] = Some(Owner::Gone(slot)));
            }
            let first = self.declared.partition_point(|declared| declared.home < id);
            let mut classes = self.declared[first..].iter().take_while(|declared| declared.home == id).peekable();
            let mut around = None;
            for (pc, child) in closures(function) {
                while let Some(declared) = classes.next_if(|declared| declared.pc < pc) {
                    let end = methods(&function.instructions, declared.pc).last().map_or(0, |last| last.member);
                    around = Some((function.instructions[declared.pc].a, end, Owner::Class(declared.class)));
                }
                let own = around.filter(|&(_, end, _)| pc < end);
                for (slot, word) in (self.slots[child]..self.slots[child + 1]).zip(&function.instructions[pc + 1..]) {
                    let class = match *word {
                        Word { a: 0, b, .. } => own.filter(|&(reg, ..)| reg == b).map(|(.., class)| class),
                        Word { a: 2, b, .. } => self.class_in[self.slots[id] + usize::from(b)],
                        _ => None,
                    };
                    let first = !std::mem::replace(&mut self.given[slot], true);
                    self.class_in[slot] = class.filter(|_| first || self.class_in[slot] == class);
                }
            }
        }
    }
}
