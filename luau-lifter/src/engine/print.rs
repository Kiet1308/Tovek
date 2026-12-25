//! The [`Tree`] as text. What the program says is settled by now: this part
//! only chooses where lines break, which operands need parentheses, and where
//! the comments about restored calls go.
//!
//! A line is tried before it is broken: the text goes straight into the
//! output, and comes off again where it runs past its room. Most tries end as
//! the text that stays, so nothing is measured apart from being printed, and a
//! try that fails costs no more than the line it was for.

mod class;
mod lines;
mod literal;
mod spelling;
mod statement;
mod table;
#[cfg(test)]
mod tests;
mod value;

pub(in crate::engine) use spelling::{Constructor, Spelling};
pub(in crate::engine) use value::is_backtick;
use value::Sign;

use super::{names::Names, tree::*};
use lines::{Source, Start};
use literal::Amounts;
use spelling::Place;
use std::{cell::Cell, ops::Range};

/// A line is broken where it would pass this column...
const WIDTH: usize = 120;
/// ...what the source has on one line already here...
const ONE_LINE: usize = 100;
/// ...but a call gets this much room wherever it starts.
const GROUP: usize = 60;
/// So many arguments that are single words stand on one line of up to that many
/// columns, whatever the source had.
const WORDS: u32 = 5;
const WORDS_WIDTH: usize = 80;

/// Why a text cannot stand as it was tried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stop {
    /// It runs past its room; out of a try: past what the caller takes.
    Over,
    /// A line ends in it, and the first one fits.
    Break,
}

type Print = Result<(), Stop>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// The text stays.
    Real,
    /// Tried on one line.
    Strict,
    /// Tried up to where its first line ends: a function or a table at the end
    /// goes on below.
    Loose,
}

/// What came of a try.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tried {
    /// The text stands.
    Kept,
    /// It may be laid out so, but not all of it as it was tried: print it
    /// once more. Nothing is left of the try.
    Again,
    /// Nor does the layout fit.
    Over,
}

/// What the comment at the end of a line has to say about restored calls.
#[derive(Clone, Copy, Default)]
struct Site {
    /// One starts on this line, or in a string that ends on it, and nothing
    /// says so yet.
    due: bool,
    /// So many call the function whose header ends here.
    helper: u32,
    /// Inside a backtick string, where no comment can stand.
    quoted: bool,
}

/// What a try has to take back, beside the text.
#[derive(Clone, Copy, Default)]
struct State {
    level: usize,
    /// Where the current line starts in the output.
    line: usize,
    /// Bytes of the line that belong to the character before them.
    wide: usize,
    /// What follows the value being printed.
    next: Next,
    amounts: Amounts,
    /// In a table the source has on one line, with all it holds.
    on_line: bool,
    site: Site,
}

#[derive(Clone, Copy, Default)]
struct Next {
    /// The source line it starts on, or zero.
    line: u32,
    /// Its own words have that line. Else it is what stands further out, with
    /// a line for each bracket and `end` between, and it may start below that.
    told: bool,
}

impl Next {
    fn told(line: u32) -> Self {
        Self { line, told: line != 0 }
    }

    /// What follows inside of it, with brackets on so many lines between.
    fn inside(self, brackets: u32) -> Self {
        Self { line: self.line.saturating_sub(brackets), told: self.told && brackets == 0 }
    }
}

/// An operand of a chain with the operator before it, spaces around, and
/// whether it needs parentheses.
#[derive(Clone, Copy)]
struct Operand {
    operator: Sign,
    value: Id,
    grouped: bool,
    place: Place,
}

/// Storage that goes from tree to tree.
#[derive(Default)]
pub(in crate::engine) struct Workspace {
    work: Vec<Operand>,
    chain: Vec<Operand>,
    steps: Vec<Id>,
    rows: Vec<Start>,
    legal: Vec<Cell<Option<bool>>>,
    ends: Vec<Cell<u32>>,
}

struct Printer<'a, const SEEN: bool> {
    tree: &'a Tree,
    names: &'a Names,
    strings: &'a [&'a [u8]],
    bytes: &'a [u8],
    spelling: &'a Spelling,
    source: Source<'a>,
    out: Vec<u8>,
    at: State,
    mode: Mode,
    /// How long the output may get: for now, and in the end.
    limit: usize,
    budget: usize,
    /// Everything tried so far would print the same for good.
    steady: bool,
    /// Tables open, also those the source has on one line.
    opens: bool,
    /// Counts the restored calls printed.
    restored: u32,
    /// Comments in few words.
    brief: bool,
    /// Strings with nothing to escape are taken for UTF-8: all of the text is
    /// looked at in the end.
    trusts: bool,
    events: Vec<(What, Range<usize>)>,
    // ---- scratch, used from the end
    work: Vec<Operand>,
    chain: Vec<Operand>,
    steps: Vec<Id>,
    rows: Vec<Start>,
    /// By string of the chunk: whether source can call something so, once that
    /// is asked.
    legal: Vec<Cell<Option<bool>>>,
}

/// The text of a tree. None: it is longer than `limit` bytes. `bytes`: where
/// the strings lie, if anybody knows.
pub(in crate::engine) fn print(
    tree: &Tree,
    names: &Names,
    strings: &[&[u8]],
    bytes: &[u8],
    spelling: &Spelling,
    limit: usize,
    work: &mut Workspace,
) -> Option<String> {
    let mut text = |trusts| {
        let mut printer = Printer::<false>::new(tree, names, strings, spelling, limit, std::mem::take(work));
        (printer.bytes, printer.trusts) = (bytes, trusts);
        printer.program().ok()?;
        Some(printer.text(work).0)
    };
    // Hardly any script has a string that looks like text and is none.
    String::from_utf8(text(true)?).ok().or_else(|| text(false).map(proven))
}

fn proven(text: Vec<u8>) -> String {
    String::from_utf8(text).expect("every string of the program is escaped")
}

/// [`print`], and where its parts stand, in the order they start. `brief`:
/// with short comments, whose full text is in the events.
pub(in crate::engine) fn print_seen(
    tree: &Tree,
    names: &Names,
    strings: &[&[u8]],
    spelling: &Spelling,
    limit: usize,
    brief: bool,
) -> Option<(String, Vec<Event>)> {
    let mut printer = Printer::<true>::new(tree, names, strings, spelling, limit, Workspace::default());
    printer.brief = brief;
    printer.program().ok()?;
    let (text, events) = printer.text(&mut Workspace::default());
    let text = proven(text);
    let events = locate(&text, events);
    Some((text, events))
}

/// A place in the printed text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::engine) struct Position {
    pub byte: usize,
    /// From one.
    pub line: usize,
    /// From one, in characters. A tab is one.
    pub column: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Event {
    pub what: What,
    pub start: Position,
    pub end: Position,
}

/// How a function expression is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) enum Kind {
    Anonymous,
    /// After the `=` of an assignment or a declaration.
    Assigned,
    /// `local function f`: from the word `function`, as the two below.
    Local,
    Named,
    Method,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) enum Role {
    Declaration,
    FunctionDeclaration,
    Parameter,
    Iteration,
    Read,
    Target,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::engine) enum What {
    /// `name`: the bytes that say what it is called or stored into.
    Function {
        function: FnId,
        kind: Kind,
        name: Range<usize>,
    },
    /// A restored call.
    Call(Id),
    Variable {
        local: Local,
        role: Role,
    },
    /// A comment about restored calls: the count beside the function they
    /// call, zero for the one beside such a call.
    Comment(u32),
    /// Any other comment.
    Note,
}

/// What a comment says in full.
pub(in crate::engine) fn comment(calls: u32) -> String {
    match calls {
        0 => "inferred equivalent call".into(),
        1 => "1 equivalent call inferred from this helper".into(),
        _ => format!("{calls}{SEVERAL}"),
    }
}

const SEVERAL: &str = " equivalent calls inferred from this helper";

/// Lines and columns for byte ranges, in one walk over the text.
fn locate(text: &str, events: Vec<(What, Range<usize>)>) -> Vec<Event> {
    let mut marks: Vec<_> = events
        .iter()
        .enumerate()
        .flat_map(|(at, (_, range))| [(range.start, 2 * at), (range.end, 2 * at + 1)])
        .collect();
    marks.sort_unstable();
    let mut done = vec![Position::default(); marks.len()];
    let mut here = Position { byte: 0, line: 1, column: 1 };
    for (byte, mark) in marks {
        for &passed in &text.as_bytes()[here.byte..byte] {
            if passed == b'\n' {
                here.line += 1;
                here.column = 1;
            } else {
                here.column += usize::from(!continues(passed));
            }
        }
        here.byte = byte;
        done[mark] = here;
    }
    let mut events: Vec<_> = events
        .into_iter()
        .zip(done.chunks(2))
        .map(|((what, _), ends)| Event { what, start: ends[0], end: ends[1] })
        .collect();
    events.sort_by_key(|event| event.start.byte);
    events
}

/// Whether a byte belongs to the character before it.
fn continues(byte: u8) -> bool {
    byte & 0xC0 == 0x80
}

impl<'a, const SEEN: bool> Printer<'a, SEEN> {
    fn new(
        tree: &'a Tree,
        names: &'a Names,
        strings: &'a [&'a [u8]],
        spelling: &'a Spelling,
        limit: usize,
        work: Workspace,
    ) -> Self {
        let Workspace { mut work, mut chain, mut steps, mut rows, mut legal, ends } = work;
        work.clear();
        chain.clear();
        steps.clear();
        rows.clear();
        legal.clear();
        legal.resize(strings.len(), Cell::new(None));
        Self {
            tree,
            names,
            strings,
            bytes: &[],
            spelling,
            source: Source::new(tree, ends),
            out: Vec::with_capacity((16 * tree.exprs.len()).min(limit)),
            at: State::default(),
            mode: Mode::Real,
            limit,
            budget: limit,
            steady: true,
            opens: false,
            restored: 0,
            brief: false,
            trusts: false,
            events: Vec::new(),
            work,
            chain,
            steps,
            rows,
            legal,
        }
    }

    fn program(&mut self) -> Print {
        let main = &self.tree.functions[0];
        if self.tree.native {
            self.put("--!native");
            if !main.body.is_empty() {
                self.newline();
            }
        }
        self.heading();
        self.left_out(main)?;
        self.block(main.body)?;
        if self.out.len() > self.budget { Err(Stop::Over) } else { Ok(()) }
    }

    /// What libraries the functions of the program are from.
    fn heading(&mut self) {
        for line in self.tree.heading.lines() {
            self.note(line);
            self.newline();
        }
        if !self.tree.heading.is_empty() {
            // It is not about the first statement.
            self.newline();
        }
    }

    /// The text and the events. Leaves the storage in `room`.
    fn text(self, room: &mut Workspace) -> (Vec<u8>, Vec<(What, Range<usize>)>) {
        let Self { work, chain, steps, rows, legal, source: Source { ends, .. }, .. } = self;
        *room = Workspace { work, chain, steps, rows, legal, ends };
        (self.out, self.events)
    }

    // ---- writing

    /// Inlined, so that the size of a literal is known where it is copied.
    #[inline(always)]
    fn put(&mut self, text: &str) {
        self.out.extend_from_slice(text.as_bytes());
    }

    fn byte(&mut self, byte: u8) {
        self.out.push(byte);
    }

    fn indent(&mut self) {
        // As in `literal::write`: always so many, and too much falls off.
        const SHALLOW: usize = 16;
        let end = self.out.len() + self.at.level;
        if self.at.level <= SHALLOW {
            self.out.extend_from_slice(&[b'\t'; SHALLOW]);
            self.out.truncate(end);
        } else {
            self.out.resize(end, b'\t');
        }
    }

    /// Ends a line outside of a statement.
    fn newline(&mut self) {
        self.byte(b'\n');
        self.at.line = self.out.len();
        self.at.wide = 0;
    }

    /// Ends a line in a statement. A try whose line stands up to here goes on
    /// for good: what follows has lines of its own.
    fn line_break(&mut self) -> Print {
        self.line_ends()?;
        if !self.at.site.quoted {
            self.end_site();
        }
        self.newline();
        Ok(())
    }

    /// Whether the current line may end here.
    fn line_ends(&mut self) -> Print {
        if self.mode != Mode::Real {
            if self.out.len() > self.limit {
                return Err(Stop::Over);
            }
            if self.mode == Mode::Strict || !self.steady || self.column() > WIDTH {
                return Err(Stop::Break);
            }
            self.mode = Mode::Real;
            self.limit = self.budget;
        }
        Ok(())
    }

    /// The comments of a line that ends here, if any are owed.
    fn end_site(&mut self) {
        if std::mem::take(&mut self.at.site.due) {
            self.comment(0);
        }
        match std::mem::take(&mut self.at.site.helper) {
            0 => {}
            calls => self.comment(calls),
        }
    }

    fn comment(&mut self, calls: u32) {
        self.byte(b' ');
        let start = self.out.len();
        self.put("-- ");
        match (self.brief, calls) {
            (true, 0) => self.put("inferred call"),
            (true, _) => self.put("inferred helper"),
            (false, 0) => self.put("inferred equivalent call"),
            (false, 1) => self.put(&comment(calls)),
            (false, _) => {
                self.put(itoa::Buffer::new().format(calls));
                self.put(SEVERAL);
            }
        }
        self.seen(What::Comment(calls), start);
    }

    /// A comment that is not about calls.
    fn note(&mut self, text: &str) {
        let start = self.out.len();
        self.put(text);
        self.seen(What::Note, start);
    }

    /// What was printed from `start` on.
    fn seen(&mut self, what: What, start: usize) {
        if SEEN {
            self.events.push((what, start..self.out.len()));
        }
    }

    // ---- room

    fn trying(&self) -> bool {
        self.mode != Mode::Real
    }

    /// The characters of the line so far. Every level of indentation counts
    /// three more than its tab, also in a line that began at another level.
    fn column(&self) -> usize {
        self.out.len() - self.at.line - self.at.wide + 3 * self.at.level
    }

    fn room(&self, width: usize) -> usize {
        width.saturating_sub(self.column())
    }

    /// Prints into `room` columns, of which the last `spare` stay free. The
    /// text stays if it fits and is what would be printed there for good.
    fn attempt(
        &mut self,
        mode: Mode,
        room: usize,
        spare: usize,
        print: impl FnOnce(&mut Self) -> Print,
    ) -> Result<Tried, Stop> {
        debug_assert!(!self.trying());
        let (at, out, events) = (self.at, self.out.len(), self.events.len());
        let (work, chain, steps, rows) = (self.work.len(), self.chain.len(), self.steps.len(), self.rows.len());
        self.mode = mode;
        self.limit = out + room;
        self.steady = true;
        let done = print(self);
        if self.mode == Mode::Real {
            return done.map(|()| Tried::Kept);
        }
        self.mode = Mode::Real;
        let fits = self.out.len() + spare <= self.limit;
        self.limit = self.budget;
        let tried = match done {
            Ok(()) if !fits => Tried::Over,
            Ok(()) if self.steady && self.column() <= WIDTH => return Ok(Tried::Kept),
            Ok(()) => Tried::Again,
            Err(Stop::Break) if mode == Mode::Loose => Tried::Again,
            Err(_) => Tried::Over,
        };
        self.at = at;
        self.out.truncate(out);
        self.events.truncate(events);
        self.work.truncate(work);
        self.chain.truncate(chain);
        self.steps.truncate(steps);
        self.rows.truncate(rows);
        Ok(tried)
    }

    /// Prints it if it can be laid out so in `room`; whether it was.
    fn fits(
        &mut self,
        mode: Mode,
        room: usize,
        spare: usize,
        print: impl Fn(&mut Self) -> Print,
    ) -> Result<bool, Stop> {
        Ok(match self.attempt(mode, room, spare, &print)? {
            Tried::Kept => true,
            Tried::Again => {
                print(self)?;
                true
            }
            Tried::Over => false,
        })
    }
}
