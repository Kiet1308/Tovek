//! The paths Luau's compiler calls builtins by (`Compiler/src/Builtins.cpp`),
//! by builtin id. A FASTCALL runs the builtin of its id; the call after it,
//! which runs instead when the environment is not the standard one, names the
//! builtin by one of these paths.

/// Whether some call takes all results of a builtin that gives one: at -O2
/// Luau takes that one.
pub(crate) fn spreads_one_result(chunk: &crate::deserializer::chunk::Chunk) -> bool {
    use crate::{instruction::Instruction, op_code::OpCode::*};
    chunk.functions.iter().any(|function| function.instructions.iter().enumerate().any(|(pc, instruction)| match *instruction {
        Instruction::BC { op_code: LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3, a, c, .. }
            if ast::untruncate_arguments::one_result_builtin(a) =>
        {
            matches!(function.instructions.get(pc + usize::from(c) + 1), Some(Instruction::BC { op_code: LOP_CALL | LOP_CALLFB, c: 0, .. }))
        }
        _ => false,
    }))
}

/// The paths that name builtin `id`, or `None` for an id whose name the
/// compiler takes from its options (the vector constructor, Roblox's
/// `Vector3.new`) or that this table does not know.
pub(crate) fn builtin_paths(id: u8) -> Option<&'static [&'static str]> {
    Some(match id {
        1 => &["assert"],
        2 => &["math.abs"],
        3 => &["math.acos"],
        4 => &["math.asin"],
        5 => &["math.atan2"],
        6 => &["math.atan"],
        7 => &["math.ceil"],
        8 => &["math.cosh"],
        9 => &["math.cos"],
        10 => &["math.deg"],
        11 => &["math.exp"],
        12 => &["math.floor"],
        13 => &["math.fmod"],
        14 => &["math.frexp"],
        15 => &["math.ldexp"],
        16 => &["math.log10"],
        17 => &["math.log"],
        18 => &["math.max"],
        19 => &["math.min"],
        20 => &["math.modf"],
        21 => &["math.pow"],
        22 => &["math.rad"],
        23 => &["math.sinh"],
        24 => &["math.sin"],
        25 => &["math.sqrt"],
        26 => &["math.tanh"],
        27 => &["math.tan"],
        28 => &["bit32.arshift"],
        29 => &["bit32.band"],
        30 => &["bit32.bnot"],
        31 => &["bit32.bor"],
        32 => &["bit32.bxor"],
        33 => &["bit32.btest"],
        34 => &["bit32.extract"],
        35 => &["bit32.lrotate"],
        36 => &["bit32.lshift"],
        37 => &["bit32.replace"],
        38 => &["bit32.rrotate"],
        39 => &["bit32.rshift"],
        40 => &["type"],
        41 => &["string.byte"],
        42 => &["string.char"],
        43 => &["string.len"],
        44 => &["typeof"],
        45 => &["string.sub"],
        46 => &["math.clamp"],
        47 => &["math.sign"],
        48 => &["math.round"],
        49 => &["rawset"],
        50 => &["rawget"],
        51 => &["rawequal"],
        52 => &["table.insert"],
        53 => &["unpack", "table.unpack"],
        55 => &["bit32.countlz"],
        56 => &["bit32.countrz"],
        57 => &["select"],
        58 => &["rawlen"],
        60 => &["getmetatable"],
        61 => &["setmetatable"],
        62 => &["tonumber"],
        63 => &["tostring"],
        64 => &["bit32.byteswap"],
        65 => &["buffer.readi8"],
        66 => &["buffer.readu8"],
        67 => &["buffer.writei8", "buffer.writeu8"],
        68 => &["buffer.readi16"],
        69 => &["buffer.readu16"],
        70 => &["buffer.writei16", "buffer.writeu16"],
        71 => &["buffer.readi32"],
        72 => &["buffer.readu32"],
        73 => &["buffer.writei32", "buffer.writeu32"],
        74 => &["buffer.readf32"],
        75 => &["buffer.writef32"],
        76 => &["buffer.readf64"],
        77 => &["buffer.writef64"],
        78 => &["vector.magnitude"],
        79 => &["vector.normalize"],
        80 => &["vector.cross"],
        81 => &["vector.dot"],
        82 => &["vector.floor"],
        83 => &["vector.ceil"],
        84 => &["vector.abs"],
        85 => &["vector.sign"],
        86 => &["vector.clamp"],
        87 => &["vector.min"],
        88 => &["vector.max"],
        89 => &["math.lerp"],
        90 => &["vector.lerp"],
        91 => &["math.isnan"],
        92 => &["math.isinf"],
        93 => &["math.isfinite"],
        94 => &["integer.create"],
        95 => &["integer.tonumber"],
        96 => &["integer.neg"],
        97 => &["integer.add"],
        98 => &["integer.sub"],
        99 => &["integer.mul"],
        100 => &["integer.div"],
        101 => &["integer.min"],
        102 => &["integer.max"],
        103 => &["integer.rem"],
        104 => &["integer.idiv"],
        105 => &["integer.udiv"],
        106 => &["integer.urem"],
        107 => &["integer.mod"],
        108 => &["integer.clamp"],
        109 => &["integer.band"],
        110 => &["integer.bor"],
        111 => &["integer.bnot"],
        112 => &["integer.bxor"],
        113 => &["integer.lt"],
        114 => &["integer.le"],
        115 => &["integer.ult"],
        116 => &["integer.ule"],
        117 => &["integer.gt"],
        118 => &["integer.ge"],
        119 => &["integer.ugt"],
        120 => &["integer.uge"],
        121 => &["integer.lshift"],
        122 => &["integer.rshift"],
        123 => &["integer.arshift"],
        124 => &["integer.lrotate"],
        125 => &["integer.rrotate"],
        126 => &["integer.extract"],
        127 => &["integer.btest"],
        128 => &["integer.countrz"],
        129 => &["integer.countlz"],
        130 => &["integer.bswap"],
        131 => &["buffer.readinteger"],
        132 => &["buffer.writeinteger"],
        // Newer than the public header: what every call of Roblox's bytecode
        // with these numbers names.
        133 => &["table.create"],
        134 => &["table.clear"],
        _ => return None,
    })
}

/// A function of a library, or a global with an empty name for the library.
pub(crate) type Path<'a> = (&'a [u8], &'a [u8]);

/// Whether calls of it may take a fast path when compiled.
pub(crate) fn is_fast((library, name): Path) -> bool {
    match library {
        b"" => matches!(
            name,
            b"assert" | b"type" | b"typeof" | b"rawset" | b"rawget" | b"rawequal" | b"unpack" | b"select" | b"rawlen"
                | b"getmetatable" | b"setmetatable" | b"tonumber" | b"tostring"
        ),
        b"math" => !matches!(name, b"random" | b"randomseed" | b"noise" | b"map"),
        b"string" => matches!(name, b"byte" | b"char" | b"len" | b"sub"),
        b"table" => matches!(name, b"insert" | b"unpack"),
        b"bit32" | b"buffer" | b"vector" | b"integer" => true,
        _ => false,
    }
}

/// Whether it gives one result, whatever it is given.
pub(crate) fn gives_one((library, name): Path) -> bool {
    match library {
        b"" => matches!(
            name,
            b"type" | b"typeof" | b"rawset" | b"rawget" | b"rawequal" | b"rawlen" | b"getmetatable" | b"setmetatable"
                | b"tonumber" | b"tostring" | b"require" | b"tick" | b"time"
        ),
        b"os" => matches!(name, b"clock" | b"time" | b"date" | b"difftime"),
        b"math" => !matches!(name, b"frexp" | b"modf" | b"randomseed"),
        b"string" => matches!(name, b"char" | b"len" | b"sub" | b"format" | b"rep" | b"lower" | b"upper" | b"reverse"),
        b"table" => matches!(name, b"freeze" | b"clone" | b"create" | b"concat" | b"find" | b"move" | b"pack"),
        b"bit32" => true,
        b"buffer" => name.starts_with(b"read") || matches!(name, b"create" | b"fromstring" | b"tostring" | b"len"),
        b"vector" => true,
        b"integer" => true,
        b"Instance" | b"Vector3" | b"Vector2" | b"CFrame" | b"Color3" | b"ColorSequence" | b"ColorSequenceKeypoint"
        | b"NumberSequence" | b"NumberSequenceKeypoint" | b"NumberRange" | b"UDim" | b"UDim2" | b"Rect" | b"Ray"
        | b"Region3" | b"BrickColor" | b"TweenInfo" | b"Random" | b"DateTime" | b"Font" | b"RaycastParams"
        | b"OverlapParams" => {
            name.starts_with(b"new") || name.starts_with(b"from") || matches!(name, b"Angles" | b"lookAt" | b"now")
        }
        _ => false,
    }
}

/// Whether it gives something, never nil, or raises. For Roblox's constructors
/// by their names.
pub(crate) fn makes((library, name): Path) -> bool {
    match library {
        b"" => matches!(name, b"type" | b"typeof" | b"setmetatable" | b"tostring" | b"rawlen" | b"rawequal"),
        b"table" => matches!(name, b"freeze" | b"clone" | b"create" | b"pack" | b"concat"),
        b"string" => name == b"split" || gives_one((library, name)),
        b"os" => matches!(name, b"time" | b"date" | b"clock"),
        b"math" | b"bit32" | b"vector" | b"buffer" | b"integer" => gives_one((library, name)),
        b"coroutine" => matches!(name, b"create" | b"wrap"),
        b"debug" | b"task" | b"utf8" => false,
        _ => {
            name.starts_with(b"new") || name.starts_with(b"from") || matches!(name, b"Angles" | b"lookAt" | b"now" | b"identity")
        }
    }
}

/// How many numbers a function takes that raises unless it gets that many.
pub(crate) fn takes((library, name): Path) -> Option<usize> {
    match (library, name) {
        (
            b"math",
            b"abs" | b"acos" | b"asin" | b"ceil" | b"cosh" | b"cos" | b"deg" | b"exp" | b"floor" | b"log10" | b"rad"
            | b"sinh" | b"sin" | b"sqrt" | b"tanh" | b"tan" | b"sign" | b"round",
        )
        | (b"bit32", b"bnot") => Some(1),
        (b"math", b"atan2" | b"fmod" | b"ldexp" | b"pow")
        | (b"bit32", b"arshift" | b"lrotate" | b"lshift" | b"rrotate" | b"rshift") => Some(2),
        (b"math", b"clamp") => Some(3),
        _ => None,
    }
}
