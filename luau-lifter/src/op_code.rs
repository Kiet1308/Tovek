use num_enum::TryFromPrimitive;

#[repr(u8)]
#[derive(Debug, TryFromPrimitive, Eq, PartialEq, Copy, Clone)]
#[allow(non_camel_case_types)]
pub enum OpCode {
    // NOP: noop
    LOP_NOP,

    // BREAK: debugger break
    LOP_BREAK,

    // LOADNIL: sets register to nil
    // A: target register
    LOP_LOADNIL,

    // LOADB: sets register to boolean and jumps to a given short offset (used to compile comparison results into a boolean)
    // A: target register
    // B: value (0/1)
    // C: jump offset
    LOP_LOADB,

    // LOADN: sets register to a number literal
    // A: target register
    // D: value (-32768..32767)
    LOP_LOADN,

    // LOADK: sets register to an entry from the constant table from the proto (number/vector/string)
    // A: target register
    // D: constant table index (0..32767)
    LOP_LOADK,

    // MOVE: move (copy) value from one register to another
    // A: target register
    // B: source register
    LOP_MOVE,

    // GETGLOBAL: load value from global table using constant string as a key
    // A: target register
    // C: predicted slot index (based on hash)
    // AUX: constant table index
    LOP_GETGLOBAL,

    // SETGLOBAL: set value in global table using constant string as a key
    // A: source register
    // C: predicted slot index (based on hash)
    // AUX: constant table index
    LOP_SETGLOBAL,

    // GETUPVAL: load upvalue from the upvalue table for the current function
    // A: target register
    // B: upvalue index
    LOP_GETUPVAL,

    // SETUPVAL: store value into the upvalue table for the current function
    // A: target register
    // B: upvalue index
    LOP_SETUPVAL,

    // CLOSEUPVALS: close (migrate to heap) all upvalues that were captured for registers >= target
    // A: target register
    LOP_CLOSEUPVALS,

    // GETIMPORT: load imported global table global from the constant table
    // A: target register
    // D: constant table index (0..32767); we assume that imports are loaded into the constant table
    // AUX: 3 10-bit indices of constant strings that, combined, constitute an import path; length of the path is set by the top 2 bits (1,2,3)
    LOP_GETIMPORT,

    // GETTABLE: load value from table into target register using key from register
    // A: target register
    // B: table register
    // C: index register
    LOP_GETTABLE,

    // SETTABLE: store source register into table using key from register
    // A: source register
    // B: table register
    // C: index register
    LOP_SETTABLE,

    // GETTABLEKS: load value from table into target register using constant string as a key
    // A: target register
    // B: table register
    // C: predicted slot index (based on hash)
    // AUX: constant table index
    LOP_GETTABLEKS,

    // SETTABLEKS: store source register into table using constant string as a key
    // A: source register
    // B: table register
    // C: predicted slot index (based on hash)
    // AUX: constant table index
    LOP_SETTABLEKS,

    // GETTABLEN: load value from table into target register using small integer index as a key
    // A: target register
    // B: table register
    // C: index-1 (index is 1..256)
    LOP_GETTABLEN,

    // SETTABLEN: store source register into table using small integer index as a key
    // A: source register
    // B: table register
    // C: index-1 (index is 1..256)
    LOP_SETTABLEN,

    // NEWCLOSURE: create closure from a child proto; followed by a CAPTURE instruction for each upvalue
    // A: target register
    // D: child proto index (0..32767)
    LOP_NEWCLOSURE,

    // NAMECALL: prepare to call specified method by name by loading function from source register using constant index into target register and copying source register into target register + 1
    // A: target register
    // B: source register
    // C: predicted slot index (based on hash)
    // AUX: constant table index
    // Note that this instruction must be followed directly by CALL; it prepares the arguments
    // This instruction is roughly equivalent to GETTABLEKS + MOVE pair, but we need a special instruction to support custom __namecall metamethod
    LOP_NAMECALL,

    // CALL: call specified function
    // A: register where the function object lives, followed by arguments; results are placed starting from the same register
    // B: argument count + 1, or 0 to preserve all arguments up to top (MULTRET)
    // C: result count + 1, or 0 to preserve all values and adjust top (MULTRET)
    LOP_CALL,

    // RETURN: returns specified values from the function
    // A: register where the returned values start
    // B: number of returned values + 1, or 0 to return all values up to top (MULTRET)
    LOP_RETURN,

    // JUMP: jumps to target offset
    // D: jump offset (-32768..32767; 0 means "next instruction" aka "don't jump")
    LOP_JUMP,

    // JUMPBACK: jumps to target offset; this is equivalent to JUMP but is used as a safepoint to be able to interrupt while/repeat loops
    // D: jump offset (-32768..32767; 0 means "next instruction" aka "don't jump")
    LOP_JUMPBACK,

    // JUMPIF: jumps to target offset if register is not nil/false
    // A: source register
    // D: jump offset (-32768..32767; 0 means "next instruction" aka "don't jump")
    LOP_JUMPIF,

    // JUMPIFNOT: jumps to target offset if register is nil/false
    // A: source register
    // D: jump offset (-32768..32767; 0 means "next instruction" aka "don't jump")
    LOP_JUMPIFNOT,

    // JUMPIFEQ, JUMPIFLE, JUMPIFLT, JUMPIFNOTEQ, JUMPIFNOTLE, JUMPIFNOTLT: jumps to target offset if the comparison is true (or false, for NOT variants)
    // A: source register 1
    // D: jump offset (-32768..32767; 1 means "next instruction" aka "don't jump")
    // AUX: source register 2
    LOP_JUMPIFEQ,
    LOP_JUMPIFLE,
    LOP_JUMPIFLT,
    LOP_JUMPIFNOTEQ,
    LOP_JUMPIFNOTLE,
    LOP_JUMPIFNOTLT,

    // ADD, SUB, MUL, DIV, MOD, POW: compute arithmetic operation between two source registers and put the result into target register
    // A: target register
    // B: source register 1
    // C: source register 2
    LOP_ADD,
    LOP_SUB,
    LOP_MUL,
    LOP_DIV,
    LOP_MOD,
    LOP_POW,

    // ADDK, SUBK, MULK, DIVK, MODK, POWK: compute arithmetic operation between the source register and a constant and put the result into target register
    // A: target register
    // B: source register
    // C: constant table index (0..255); must refer to a number
    LOP_ADDK,
    LOP_SUBK,
    LOP_MULK,
    LOP_DIVK,
    LOP_MODK,
    LOP_POWK,

    // AND, OR: perform `and` or `or` operation (selecting first or second register based on whether the first one is truthy) and put the result into target register
    // A: target register
    // B: source register 1
    // C: source register 2
    LOP_AND,
    LOP_OR,

    // ANDK, ORK: perform `and` or `or` operation (selecting source register or constant based on whether the source register is truthy) and put the result into target register
    // A: target register
    // B: source register
    // C: constant table index (0..255)
    LOP_ANDK,
    LOP_ORK,

    // CONCAT: concatenate all strings between B and C (inclusive) and put the result into A
    // A: target register
    // B: source register start
    // C: source register end
    LOP_CONCAT,

    // NOT, MINUS, LENGTH: compute unary operation for source register and put the result into target register
    // A: target register
    // B: source register
    LOP_NOT,
    LOP_MINUS,
    LOP_LENGTH,

    // NEWTABLE: create table in target register
    // A: target register
    // B: table size, stored as 0 for v=0 and ceil(log2(v))+1 for v!=0
    // AUX: array size
    LOP_NEWTABLE,

    // DUPTABLE: duplicate table using the constant table template to target register
    // A: target register
    // D: constant table index (0..32767)
    LOP_DUPTABLE,

    // SETLIST: set a list of values to table in target register
    // A: target register
    // B: source register start
    // C: value count + 1, or 0 to use all values up to top (MULTRET)
    // AUX: table index to start from
    LOP_SETLIST,

    // FORNPREP: prepare a numeric for loop, jump over the loop if first iteration doesn't need to run
    // A: target register; numeric for loops assume a register layout [limit, step, index, variable]
    // D: jump offset (-32768..32767)
    // limit/step are immutable, index isn't visible to user code since it's copied into variable
    LOP_FORNPREP,

    // FORNLOOP: adjust loop variables for one iteration, jump back to the loop header if loop needs to continue
    // A: target register; see FORNPREP for register layout
    // D: jump offset (-32768..32767)
    LOP_FORNLOOP,

    // FORGLOOP: adjust loop variables for one iteration of a generic for loop, jump back to the loop header if loop needs to continue
    // A: target register; generic for loops assume a register layout [generator, state, index, variables...]
    // D: jump offset (-32768..32767)
    // AUX: variable count (1..255) in the low 8 bits, high bit indicates whether to use ipairs-style traversal in the fast path
    // loop variables are adjusted by calling generator(state, index) and expecting it to return a tuple that's copied to the user variables
    // the first variable is then copied into index; generator/state are immutable, index isn't visible to user code
    LOP_FORGLOOP,

    // FORGPREP_INEXT: prepare FORGLOOP with 2 output variables (no AUX encoding), assuming generator is luaB_inext, and jump to FORGLOOP
    // A: target register (see FORGLOOP for register layout)
    LOP_FORGPREP_INEXT,

    // FASTCALL3: perform a fast call of a built-in function using 3 register arguments
    // A: builtin function id (see LuauBuiltinFunction)
    // B: source argument register
    // C: jump offset to get to following CALL
    // AUX: source register 2 in least-significant byte
    // AUX: source register 3 in second least-significant byte
    LOP_FASTCALL3,

    // FORGPREP_NEXT: prepare FORGLOOP with 2 output variables (no AUX encoding), assuming generator is luaB_next, and jump to FORGLOOP
    // A: target register (see FORGLOOP for register layout)
    LOP_FORGPREP_NEXT,

    // NATIVECALL: start executing new function in native code
    // this is a pseudo-instruction that is never emitted by bytecode compiler, but can be constructed at runtime to accelerate native code dispatch
    LOP_NATIVECALL,

    // GETVARARGS: copy variables into the target register from vararg storage for current function
    // A: target register
    // B: variable count + 1, or 0 to copy all variables and adjust top (MULTRET)
    LOP_GETVARARGS,

    // DUPCLOSURE: create closure from a pre-created function object (reusing it unless environments diverge)
    // A: target register
    // D: constant table index (0..32767)
    LOP_DUPCLOSURE,

    // PREPVARARGS: prepare stack for variadic functions so that GETVARARGS works correctly
    // A: number of fixed arguments
    LOP_PREPVARARGS,

    // LOADKX: sets register to an entry from the constant table from the proto (number/string)
    // A: target register
    // AUX: constant table index
    LOP_LOADKX,

    // JUMPX: jumps to the target offset; like JUMPBACK, supports interruption
    // E: jump offset (-2^23..2^23; 0 means "next instruction" aka "don't jump")
    LOP_JUMPX,

    // FASTCALL: perform a fast call of a built-in function
    // A: builtin function id (see LuauBuiltinFunction)
    // C: jump offset to get to following CALL
    // FASTCALL is followed by one of (GETIMPORT, MOVE, GETUPVAL) instructions and by CALL instruction
    // This is necessary so that if FASTCALL can't perform the call inline, it can continue normal execution
    // If FASTCALL *can* perform the call, it jumps over the instructions *and* over the next CALL
    // Note that FASTCALL will read the actual call arguments, such as argument/result registers and counts, from the CALL instruction
    LOP_FASTCALL,

    // COVERAGE: update coverage information stored in the instruction
    // E: hit count for the instruction (0..2^23-1)
    // The hit count is incremented by VM every time the instruction is executed, and saturates at 2^23-1
    LOP_COVERAGE,

    // CAPTURE: capture a local or an upvalue as an upvalue into a newly created closure; only valid after NEWCLOSURE
    // A: capture type, see LuauCaptureType
    // B: source register (for VAL/REF) or upvalue index (for UPVAL/UPREF)
    LOP_CAPTURE,

    // SUBRK, DIVRK: compute arithmetic operation between the constant and a source register and put the result into target register
    // A: target register
    // B: source register
    // C: constant table index (0..255); must refer to a number
    LOP_SUBRK,
    LOP_DIVRK,

    // FASTCALL1: perform a fast call of a built-in function using 1 register argument
    // A: builtin function id (see LuauBuiltinFunction)
    // B: source argument register
    // C: jump offset to get to following CALL
    LOP_FASTCALL1,

    // FASTCALL2: perform a fast call of a built-in function using 2 register arguments
    // A: builtin function id (see LuauBuiltinFunction)
    // B: source argument register
    // C: jump offset to get to following CALL
    // AUX: source register 2 in least-significant byte
    LOP_FASTCALL2,

    // FASTCALL2K: perform a fast call of a built-in function using 1 register argument and 1 constant argument
    // A: builtin function id (see LuauBuiltinFunction)
    // B: source argument register
    // C: jump offset to get to following CALL
    // AUX: constant index
    LOP_FASTCALL2K,

    // FORGPREP: prepare loop variables for a generic for loop, jump to the loop backedge unconditionally
    // A: target register; generic for loops assume a register layout [generator, state, index, variables...]
    // D: jump offset (-32768..32767)
    LOP_FORGPREP,

    // JUMPXEQKNIL, JUMPXEQKB: jumps to target offset if the comparison with constant is true (or false, see AUX)
    // A: source register 1
    // D: jump offset (-32768..32767; 1 means "next instruction" aka "don't jump")
    // AUX: constant value (for boolean) in low bit, NOT flag (that flips comparison result) in high bit
    LOP_JUMPXEQKNIL,
    LOP_JUMPXEQKB,

    // JUMPXEQKN, JUMPXEQKS: jumps to target offset if the comparison with constant is true (or false, see AUX)
    // A: source register 1
    // D: jump offset (-32768..32767; 1 means "next instruction" aka "don't jump")
    // AUX: constant table index in low 24 bits, NOT flag (that flips comparison result) in high bit
    LOP_JUMPXEQKN,
    LOP_JUMPXEQKS,

    // IDIV: compute floor division between two source registers and put the result into target register
    // A: target register
    // B: source register 1
    // C: source register 2
    LOP_IDIV,

    // IDIVK compute floor division between the source register and a constant and put the result into target register
    // A: target register
    // B: source register
    // C: constant table index (0..255)
    LOP_IDIVK,

    // GETUDATAKS: load value from userdata into target register using constant string key
    // (atom-based userdata field access; added in bytecode v9). Equivalent to GETTABLEKS.
    // A: target register
    // B: source register (userdata)
    // C: predicted slot index
    // AUX: constant table index in the low 16 bits (LUAU_INSN_AUX_KV16); the high 16
    //      bits are the userdata atom cache and must be masked off.
    LOP_GETUDATAKS,

    // SETUDATAKS: store source register into userdata using constant string key.
    // Equivalent to SETTABLEKS. AUX layout matches GETUDATAKS (low 16 bits = const index).
    LOP_SETUDATAKS,

    // NAMECALLUDATA: prepare to call a method by name on a userdata. Equivalent to NAMECALL.
    // Must be followed by CALL or CALLFB. AUX low 16 bits = method-name constant index.
    LOP_NAMECALLUDATA,

    // NEWCLASSMEMBER: register a method on a class object (added in bytecode v10).
    // A: source register holding the class
    // B: 1 if the method is private, else 0
    // C: the method, a function
    // AUX: name of the method as a constant string; of a private one its number
    LOP_NEWCLASSMEMBER,

    // CALLFB: call a function while collecting runtime stats in a feedback slot (added in
    // bytecode v11). Identical call semantics to CALL; the feedback slot is runtime-only.
    // A/B/C: as CALL
    // AUX: feedback slot id (0xFFFFFFFF = sealed); no source-level meaning, discarded.
    LOP_CALLFB,

    // CMPPROTO: check whether register A holds a closure with a specified Luau proto id;
    // jump by D if it does not match (added in bytecode v11). Runtime/JIT guard, never
    // emitted by the compiler, with no source-level form.
    // A: closure register
    // D: jump offset if the proto doesn't match
    // AUX: proto id (NOT a constant index)
    LOP_CMPPROTO,

    // FASTPCALL: fast path for a built-in protected call (added in bytecode v14).
    // Like FASTCALL it is followed by the fallback sequence (GETIMPORT of the
    // global `pcall`/`xpcall`) and the CALL it describes; when the fast path does
    // not apply the VM simply falls through to that fallback, so it has no
    // source-level form of its own.
    // A: protected function id (0 - pcall, 1 - xpcall)
    // B: number of explicit arguments before a variadic tail
    // C: jump offset to get to following CALL
    LOP_FASTPCALL,

    // From here on: classes, bytecode version 100.

    // NEWCLASS: make a class
    // A: target register
    // B: register of the superclass, or 0xFF
    // C: 1 if other classes may extend it, else 0
    // AUX: constant table index of the class shape
    LOP_NEWCLASS,

    // CONSTRUCT: like DUPTABLE for the argument of `class { ... }`, but if B holds a class
    // without a constructor of its own that has all of these fields, the object at once
    // A: target register
    // B: register of what is called
    // AUX: feedback slot that names the template; the constant itself once the reader is done
    LOP_CONSTRUCT,

    // FINCONSTRUCT: stands before the CALL of `f { ... }` and skips it if CONSTRUCT made the object
    // A: register of the argument
    // C: jump offset to get to the CALL
    LOP_FINCONSTRUCT,

    // GETPRIVATEFIELD: read a private field or method of an object or class
    // A: target register
    // B: object, or class
    // C: upvalue that holds the class whose member it is
    // AUX: number of the member in the low 8 bits, then a bit for a method and one for
    //      `object:_method(...)`, which puts the object into A + 1
    LOP_GETPRIVATEFIELD,

    // SETPRIVATEFIELD: store a private field of an object
    // A: source register
    // B, C, AUX: as GETPRIVATEFIELD, always a field
    LOP_SETPRIVATEFIELD,

    // Enum entry for number of opcodes, not a valid opcode by itself!
    LOP__COUNT,
}

// Compile-time guard: new opcodes go to the end, so that the numbers of the others
// are unchanged (any mid-insert would corrupt decoding of every prior version).
const _: () = assert!(
    OpCode::LOP_IDIVK as u8 == 82
        && OpCode::LOP_GETUDATAKS as u8 == 83
        && OpCode::LOP_CMPPROTO as u8 == 88
        && OpCode::LOP_FASTPCALL as u8 == 89
        && OpCode::LOP_NEWCLASS as u8 == 90
        && OpCode::LOP__COUNT as u8 == 95
);

/// Every operation, by its number.
pub(crate) const ALL: [OpCode; OpCode::LOP__COUNT as usize] = {
    use OpCode::*;
    let all = [
        LOP_NOP, LOP_BREAK, LOP_LOADNIL, LOP_LOADB, LOP_LOADN, LOP_LOADK, LOP_MOVE, LOP_GETGLOBAL, LOP_SETGLOBAL,
        LOP_GETUPVAL, LOP_SETUPVAL, LOP_CLOSEUPVALS, LOP_GETIMPORT, LOP_GETTABLE, LOP_SETTABLE, LOP_GETTABLEKS,
        LOP_SETTABLEKS, LOP_GETTABLEN, LOP_SETTABLEN, LOP_NEWCLOSURE, LOP_NAMECALL, LOP_CALL, LOP_RETURN, LOP_JUMP,
        LOP_JUMPBACK, LOP_JUMPIF, LOP_JUMPIFNOT, LOP_JUMPIFEQ, LOP_JUMPIFLE, LOP_JUMPIFLT, LOP_JUMPIFNOTEQ,
        LOP_JUMPIFNOTLE, LOP_JUMPIFNOTLT, LOP_ADD, LOP_SUB, LOP_MUL, LOP_DIV, LOP_MOD, LOP_POW, LOP_ADDK, LOP_SUBK,
        LOP_MULK, LOP_DIVK, LOP_MODK, LOP_POWK, LOP_AND, LOP_OR, LOP_ANDK, LOP_ORK, LOP_CONCAT, LOP_NOT, LOP_MINUS,
        LOP_LENGTH, LOP_NEWTABLE, LOP_DUPTABLE, LOP_SETLIST, LOP_FORNPREP, LOP_FORNLOOP, LOP_FORGLOOP,
        LOP_FORGPREP_INEXT, LOP_FASTCALL3, LOP_FORGPREP_NEXT, LOP_NATIVECALL, LOP_GETVARARGS, LOP_DUPCLOSURE,
        LOP_PREPVARARGS, LOP_LOADKX, LOP_JUMPX, LOP_FASTCALL, LOP_COVERAGE, LOP_CAPTURE, LOP_SUBRK, LOP_DIVRK,
        LOP_FASTCALL1, LOP_FASTCALL2, LOP_FASTCALL2K, LOP_FORGPREP, LOP_JUMPXEQKNIL, LOP_JUMPXEQKB, LOP_JUMPXEQKN,
        LOP_JUMPXEQKS, LOP_IDIV, LOP_IDIVK, LOP_GETUDATAKS, LOP_SETUDATAKS, LOP_NAMECALLUDATA, LOP_NEWCLASSMEMBER,
        LOP_CALLFB, LOP_CMPPROTO, LOP_FASTPCALL, LOP_NEWCLASS, LOP_CONSTRUCT, LOP_FINCONSTRUCT, LOP_GETPRIVATEFIELD,
        LOP_SETPRIVATEFIELD,
    ];
    let mut at = 0;
    while at < all.len() {
        assert!(all[at] as usize == at);
        at += 1;
    }
    all
};

/// The operations whose next word belongs to them, one bit each.
pub(crate) const AUX: u128 = {
    use OpCode::*;
    let with = [
        LOP_GETGLOBAL, LOP_SETGLOBAL, LOP_GETIMPORT, LOP_GETTABLEKS, LOP_SETTABLEKS,
        LOP_NAMECALL, LOP_JUMPIFEQ, LOP_JUMPIFLE, LOP_JUMPIFLT, LOP_JUMPIFNOTEQ,
        LOP_JUMPIFNOTLE, LOP_JUMPIFNOTLT, LOP_NEWTABLE, LOP_SETLIST, LOP_FORGLOOP,
        LOP_LOADKX, LOP_FASTCALL2, LOP_FASTCALL2K, LOP_FASTCALL3, LOP_JUMPXEQKNIL,
        LOP_JUMPXEQKB, LOP_JUMPXEQKN, LOP_JUMPXEQKS, LOP_GETUDATAKS, LOP_SETUDATAKS,
        LOP_NAMECALLUDATA, LOP_NEWCLASSMEMBER, LOP_CALLFB, LOP_CMPPROTO, LOP_NEWCLASS, LOP_CONSTRUCT,
        LOP_GETPRIVATEFIELD, LOP_SETPRIVATEFIELD,
    ];
    let (mut bits, mut at) = (0, 0);
    while at < with.len() {
        bits |= 1 << with[at] as u8;
        at += 1;
    }
    bits
};

impl OpCode {
    #[inline]
    pub(crate) const fn has_aux(self) -> bool {
        AUX >> self as u8 & 1 != 0
    }
}
