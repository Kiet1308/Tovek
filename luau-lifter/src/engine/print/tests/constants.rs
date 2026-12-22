//! Literals, and the spellings of folded constants. While the old modules are
//! here, they are asked as well.

use super::*;
use ast::{Block, Literal, RValue, Return};
use std::f64::consts::PI;

/// How the old printer writes a value.
fn old(literal: Literal) -> String {
    literal.to_string()
}

/// Pseudo random bits, the same every time.
fn bits(count: usize) -> impl Iterator<Item = u64> {
    let mut state = 7u64;
    (0..count).map(move |_| {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        state ^ state >> 31
    })
}

/// The text of every value, printed as one list.
fn texts(ids: impl Fn(&Build) -> Vec<Id>, spelling: &Spelling) -> Vec<String> {
    let b = Build::default();
    let ids = ids(&b);
    let lines: Vec<_> = ids.iter().map(|&id| b.give(&[id])).collect();
    let text = b.spelled(&lines, spelling);
    let texts: Vec<_> =
        text.split("return ").skip(1).map(|text| text.trim_end_matches(['\n', ';']).to_owned()).collect();
    assert_eq!(texts.len(), ids.len());
    texts
}

#[test]
fn numbers_read_back_to_the_same_bits() {
    let mut numbers = vec![
        0.0,
        -0.0,
        1.0,
        -1.0,
        0.1,
        1e15,
        1e16,
        999999999999999.0,
        1e100,
        1e-5,
        1e-7,
        1.5e-7,
        f64::MAX,
        f64::MIN_POSITIVE,
        f64::INFINITY,
        -f64::INFINITY,
        f64::NAN,
        -f64::NAN,
        PI,
        9007199254740992.0,
        0.5,
        1.2345678901234568e20,
    ];
    numbers.extend(bits(4000).map(f64::from_bits));
    numbers.extend(bits(4000).map(|bits| (bits as i64 >> (bits % 60)) as f64));
    let shown = texts(|b| numbers.iter().map(|&number| b.number(number)).collect(), &Spelling::default());
    for (&number, shown) in numbers.iter().zip(&shown) {
        assert_eq!(*shown, old(Literal::Number(number)), "{number:?}");
    }
    let whole = [0, 5, -42, 9007199254740993, i64::MAX, i64::MIN];
    let shown = texts(|b| whole.iter().map(|&number| b.add(Expr::Integer(number))).collect(), &Spelling::default());
    assert_eq!(shown, ["0i", "5i", "-42i", "9007199254740993i", "9223372036854775807i", "0x8000000000000000i"]);
}

#[test]
fn strings_are_escaped_as_little_as_possible() {
    let mut strings: Vec<Vec<u8>> = [
        "đăng nhập 7 ngày - ô_ngày_giờ ✓",
        "café\n1",
        "界\u{85}7\u{9f}8é",
        "\0\u{c}\t\r\n\"\\'0",
        "it's",
        "a\u{7f}1",
        "",
    ]
    .iter()
    .map(|text| text.as_bytes().to_vec())
    .collect();
    strings.push(vec![b'a', 0xff, b'b', 7, b'1']);
    strings.extend((0..=255u8).flat_map(|first| (0..=255u8).map(move |second| vec![first, second])));
    strings.extend((0..256).map(|length| bits(length).map(|bits| (bits >> 32) as u8).collect()));
    let shown = texts(|b| strings.iter().map(|text| b.string(text)).collect(), &Spelling::default());
    assert_eq!(shown[1], "\"café\\n1\"");
    assert_eq!(shown[7], "\"a\\255b\\0071\"");
    for (text, shown) in strings.iter().zip(&shown) {
        assert_eq!(*shown, old(Literal::String(text.clone())), "{text:?}");
    }
}

/// A text that looks like another one, or that shows the code behind it in
/// another order than it runs.
#[test]
fn what_nobody_sees_is_escaped() {
    assert_eq!(value(|b| b.string("ad\u{200b}min")), "\"ad\\226\\128\\139min\"");
    assert_eq!(value(|b| b.string("\u{202e}1 é \u{2066}\u{feff}")), r#""\226\128\1741 é \226\129\166\239\187\191""#);
    let format = value(|b| b.one(b.method(b.string("\u{202e}%*"), "format", &[b.global("x")])));
    assert_eq!(format, r#"(("\226\128\174%*"):format(x))"#);
    let prose = "first line\nsecond line\n\u{202e}end";
    assert!(value(|b| b.string(prose)).starts_with("\"first line\\n"));
    // What joins and colors the parts of a picture stays.
    let family = "👨\u{200d}👩 ❤\u{fe0f}";
    assert_eq!(value(|b| b.string(family)), format!("\"{family}\""));
}

#[test]
fn prose_stands_between_long_brackets() {
    let long = |text: &str| value(|b| b.string(text));
    let message = "Something went wrong.\nPlease try again later,\nor contact support.";
    assert_eq!(long(message), format!("[[\n{message}]]"));
    assert_eq!(long("first a]]\nsecond b]=]\nc"), "[==[\nfirst a]]\nsecond b]=]\nc]==]");
    assert_eq!(long("first line\nsecond line\nc]"), "[=[\nfirst line\nsecond line\nc]]=]");
    // Not a pattern, a format, a few words, or what the lexer would change.
    for quoted in [
        "\nPromise created at:\n\n",
        "first line\nsecond line\nthird line\n",
        "^.-\n(.-)\nsomething long",
        "Value: %s\nanother long line\nend",
        "short\nlines\nhere",
        "a long first line\nonly two lines",
        "first line\r\nsecond line\nend",
        "first line\nsecond line\n\0",
    ] {
        assert!(long(quoted).starts_with('"'), "{quoted:?}");
    }
    // Every way brackets can stand in the text and at its end.
    let mut strings = Vec::new();
    for length in 1..=7u32 {
        for mut code in 0..3usize.pow(length) {
            let mut text = b"first line\nsecond line\n".to_vec();
            for _ in 0..length {
                text.push(b"]=x"[code % 3]);
                code /= 3;
            }
            strings.push(text);
        }
    }
    let mut taken = String::from("first line\nsecond line\nthird");
    for count in 0..=17 {
        strings.push(taken.clone().into_bytes());
        taken.push_str(&format!("]{}]x", "=".repeat(count)));
    }
    let shown = texts(|b| strings.iter().map(|text| b.string(text)).collect(), &Spelling::default());
    for (text, shown) in strings.iter().zip(&shown) {
        assert_eq!(*shown, old(Literal::String(text.clone())));
    }
}

/// `\z` skips space, also that of the string.
#[test]
fn binary_data_goes_over_several_lines() {
    let mut data = vec![0xff, b'\\', b'"', b'0', 0, b'1'];
    data.extend([b' '; 540]);
    let text = value(|b| b.string(&data));
    assert!(text.starts_with(r#""\255\\\"0\0001"#));
    assert!(text.contains("\\z\n\t\\032 "));
    assert!(text.lines().count() == 5 && text.lines().all(|line| line.len() <= 118));
    // Far to the right a line still holds more than one byte.
    let deep = program(|b| {
        let body = vec![b.declare(&["s"], &[b.string(&data)])];
        (0..40).fold(body, |body, _| vec![b.branch(&[(b.global("a"), &body)], &[])])
    });
    assert!(deep.lines().count() < 95, "{deep}");
    assert_eq!(text, old_program(Literal::String(data)));
    assert_eq!(value(|b| b.string([b' '; 540])).lines().count(), 1);
    // Tried on the line of the call, where it cannot stay.
    let call = value(|b| b.call(b.global("f"), &[b.string([0; 300]), b.number(1.0)]));
    assert!(call.starts_with("f(\n\t\"\\0\\0") && call.ends_with("\",\n\t1\n)"));
    // It would fit there as text, but does not read as such.
    let leaves = format!("\0{}", "🌿".repeat(64));
    let call = value(|b| b.call(b.global("f"), &[b.string(&leaves), b.number(1.0)]));
    assert!(call.starts_with("f(\"\\0\\240\\159"), "{call}");
}

fn old_program(value: impl Into<RValue>) -> String {
    let text = Block(vec![Return::new(vec![value.into()]).into()]).to_string();
    text.strip_prefix("return ").unwrap().to_owned()
}

/// `x * number` and `number` as the old passes spell them.
fn old_spelled(fractions: &ast::spell_constants::Fractions, number: f64, operand: bool, math: bool) -> String {
    let literal = || RValue::from(Literal::Number(number));
    let one = || RValue::from(ast::Global::from("x"));
    let value = if operand { ast::Binary::new(one(), literal(), ast::BinaryOperation::Mul).into() } else { literal() };
    let mut body = Block(vec![Return::new(vec![value]).into()]);
    fractions.spell(&mut body);
    ast::library_constants::spell_library_constants(
        &mut body,
        ast::library_constants::Libraries { math, vector3: false },
    );
    body.to_string()["return ".len()..].to_owned()
}

#[test]
fn folded_numbers_are_spelled_as_the_old_passes_do() {
    let mut numbers = vec![
        PI,
        -PI,
        f64::INFINITY,
        -f64::INFINITY,
        180.0 / PI,
        PI / 180.0,
        PI / 2.0,
        1.57,
        0.5,
        90.0,
        1e-9,
        0.0,
        -0.0,
    ];
    numbers.push(f64::from_bits((PI / 2.0).to_bits() + 1));
    numbers.extend((-1450..1450).map(|half| f64::from(half) / 2.0 * (PI / 180.0)));
    numbers.extend((-110..110).map(|turns| f64::from(turns) * PI));
    for (p, q) in [
        (8, 11),
        (190, 255),
        (200, 255),
        (1492, 1920),
        (1178, 1920),
        (1, 3),
        (2, 3),
        (7, 15),
        (11, 60),
        (67, 60),
        (1, 240),
    ] {
        numbers.push(f64::from(p) / f64::from(q));
        numbers.push(-f64::from(p) / f64::from(q));
    }
    numbers.extend(
        bits(600).map(|bits| (bits % 5000) as f64 / (bits >> 40 & 1023) as f64).filter(|number| number.is_finite()),
    );
    let fractions = ast::spell_constants::Fractions::of_constants(numbers.iter().copied());
    for math in [true, false] {
        let spelling = Spelling::new(math, Constructor::Create, false, numbers.iter().copied());
        let alone = texts(|b| numbers.iter().map(|&number| b.number(number)).collect(), &spelling);
        let beside = texts(
            |b| numbers.iter().map(|&number| b.binary(b.global("x"), Binary::Mul, b.number(number))).collect(),
            &spelling,
        );
        for (at, &number) in numbers.iter().enumerate() {
            assert_eq!(alone[at], old_spelled(&fractions, number, false, math), "{number:?}");
            assert_eq!(beside[at], old_spelled(&fractions, number, true, math), "x * {number:?}");
        }
    }
}

#[test]
fn fractions_take_the_denominator_the_source_had() {
    let over = |numbers: &[f64], number: f64| {
        texts(|b| vec![b.number(number)], &Spelling::new(false, Constructor::Create, false, numbers.iter().copied()))
            .remove(0)
    };
    let alone = |number: f64| over(&[number], number);
    assert_eq!(alone(8.0 / 11.0), "8 / 11");
    assert_eq!(alone(-13.0 / 60.0), "-13 / 60");
    // A color, though alone.
    assert_eq!(alone(190.0 / 255.0), "190 / 255");
    assert_eq!(alone(1.0 / 51.0), "1 / 51");
    assert_eq!(alone(1492.0 / 1920.0), "373 / 480");
    assert_eq!(over(&[1492.0 / 1920.0, 1178.0 / 1920.0], 1492.0 / 1920.0), "1492 / 1920");
    assert_eq!(over(&[7.0 / 15.0, 11.0 / 60.0, 67.0 / 60.0], 7.0 / 15.0), "28 / 60");
    assert_eq!(over(&[2.0 / 3.0, 1.0 / 9.0, 2.0 / 9.0], 2.0 / 3.0), "2 / 3");
    // Another number, a short decimal, too large a part.
    assert_eq!(alone(f64::from_bits((8.0f64 / 11.0).to_bits() + 1)), "0.7272727272727274");
    assert_eq!(alone(0.35), "0.35");
    assert_eq!(alone(1000.0 / 1001.0), "0.999000999000999");
    assert_eq!(alone(f64::from(0.1f32)), "0.10000000149011612");
}

/// A spelling is an expression: it groups, and a line may go on behind it.
#[test]
fn spellings_get_the_parentheses_they_need() {
    let spelling = Spelling::new(true, Constructor::Create, false, [8.0 / 11.0, 1.0 / 3.0]);
    let shown = |build: fn(&Build) -> Id| texts(|b| vec![build(b)], &spelling).remove(0);
    assert_eq!(shown(|b| b.binary(b.number(1.0 / 3.0), Binary::Pow, b.number(2.0))), "(1 / 3) ^ 2");
    assert_eq!(shown(|b| b.binary(b.global("x"), Binary::Sub, b.number(-8.0 / 11.0))), "x - -8 / 11");
    assert_eq!(shown(|b| b.binary(b.number(8.0 / 11.0), Binary::Mul, b.global("x"))), "8 / 11 * x");
    assert_eq!(shown(|b| b.unary(Unary::Minus, b.number(8.0 / 11.0))), "-(8 / 11)");
    assert_eq!(shown(|b| b.unary(Unary::Minus, b.number(-PI))), "-(-math.pi)");
    assert_eq!(shown(|b| b.binary(b.global("x"), Binary::Div, b.number(PI / 2.0))), "x / (math.pi / 2)");
    // No part of a turn beside a comparison.
    assert_eq!(shown(|b| b.binary(b.global("x"), Binary::Less, b.number(PI / 2.0))), "x < math.rad(90)");
    assert_eq!(shown(|b| b.binary(b.number(2.0 * PI), Binary::Pow, b.number(PI))), "(2 * math.pi) ^ math.pi");
    // Numbers share the line however they are spelled.
    assert_eq!(shown(|b| b.array(&vec![b.number(PI); 4])), "{ math.pi, math.pi, math.pi, math.pi }");
    assert_eq!(shown(|b| b.array(&vec![b.number(1.0 / 3.0); 4])), "{ 1 / 3, 1 / 3, 1 / 3, 1 / 3 }");
    // The spelling of a key is no name.
    assert_eq!(shown(|b| b.index(b.global("t"), b.number(1.0 / 3.0))), "t[1 / 3]");
    let ends = |number: f64| {
        let b = Build::default();
        let body = [
            b.assign(&[b.global("x")], &[b.number(number)]),
            b.run(b.call(b.or(&[b.global("f"), b.global("g")]), &[])),
        ];
        b.spelled(&body, &spelling).contains(";\n(f")
    };
    assert!(ends(PI) && ends(2.0 * PI) && ends(f64::INFINITY) && ends(PI / 6.0) && ends(180.0 / PI));
    assert!(!ends(8.0 / 11.0) && !ends(1.5));
    // `x / (math.pi / 2)`, but `x * -math.rad(90)`.
    let b = Build::default();
    let product = b.binary(b.global("x"), Binary::Mul, b.unary(Unary::Minus, b.number(PI / 2.0)));
    let body = [
        b.assign(&[b.global("x")], &[product]),
        b.run(b.marked(b.global("f"), &[], CallMarks { grouped: true, ..Default::default() })),
    ];
    assert_eq!(b.spelled(&body, &spelling), "x = x * -math.rad(90);\n(f)()");
}

#[test]
fn the_bits_a_library_takes_are_hexadecimal() {
    let spelling = Spelling::new(false, Constructor::Create, true, []);
    let shown = |name: &str, number: f64| {
        let call = |b: &Build| b.call(b.path(name), &[b.global("x"), b.number(number)]);
        texts(|b| vec![call(b)], &spelling).remove(0)
    };
    assert_eq!(shown("bit32.band", 65535.0), "bit32.band(x, 0xFFFF)");
    assert_eq!(shown("bit32.bxor", 4294967295.0), "bit32.bxor(x, 0xFFFFFFFF)");
    assert_eq!(shown("bit32.btest", 65536.0), "bit32.btest(x, 0x10000)");
    for (name, number) in [
        ("bit32.band", 7.0),
        ("bit32.band", 100.0),
        ("bit32.band", 4294967296.0),
        ("bit32.band", -1.0),
        ("bit32.lshift", 255.0),
        ("bits.band", 255.0),
    ] {
        assert_eq!(shown(name, number), format!("{name}(x, {number})"));
    }
}

#[test]
fn vectors_are_made_by_the_constructor_of_their_host() {
    let shown = |parts: [f64; 4], vector: Constructor, math: bool| {
        let spelling = Spelling::new(math, vector, false, []);
        let vector = |b: &Build| {
            b.0.borrow_mut().tree.vectors.push(parts);
            let count = b.0.borrow().tree.vectors.len() as u32;
            b.add(Expr::Vector(count - 1))
        };
        texts(|b| vec![vector(b), b.binary(b.global("x"), Binary::Pow, vector(b))], &spelling).remove(0)
    };
    use Constructor::*;
    assert_eq!(shown([0.1, 1.0, -0.0, 0.0], Create, false), "vector.create(0.1, 1, -0)");
    assert_eq!(shown([0.1, f64::INFINITY, 2.0, 0.0], Vector3, true), "Vector3.new(0.1, math.huge, 2)");
    assert_eq!(shown([1.0, f64::NEG_INFINITY, 2.0, 0.0], Create, false), "vector.create(1, -1e999, 2)");
    assert_eq!(shown([1.0, 2.0, 3.0, 4.0], Create, false), "vector.create(1, 2, 3, 4)");
    // The compiler folds the sign of a whole vector into its parts.
    assert_eq!(shown([-0.0, -10.0, -0.0, 0.0], Vector3, false), "-Vector3.new(0, 10, 0)");
    assert_eq!(shown([-1.0, -10.0, -3.0, 0.0], Vector3, false), "Vector3.new(-1, -10, -3)");
    for parts in [[0.1f32, -0.0, 3.5], [-0.0, -10.0, -0.0], [1e-7, 1e10, 16777216.0], [f32::NAN, 1.0, 2.0]] {
        let mut body = Block(vec![Return::new(vec![Literal::Vector(parts[0], parts[1], parts[2]).into()]).into()]);
        ast::library_constants::spell_vector3_constants(&mut body);
        // As the bridge and the builder widen them: by their shortest decimal.
        let wide = parts.map(|part| if part.is_nan() { f64::from(part) } else { part.to_string().parse().unwrap() });
        assert_eq!(format!("return {}", shown([wide[0], wide[1], wide[2], 0.0], Vector3, false)), body.to_string());
    }
}
