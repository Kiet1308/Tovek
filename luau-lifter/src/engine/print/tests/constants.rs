//! Literals, and the spellings of folded constants. What is printed is read
//! again as Luau reads it.

use super::*;
use std::f64::consts::PI;

/// The bytes of a string literal.
fn unquoted(text: &str) -> Vec<u8> {
    if let Some(rest) = text.strip_prefix('[') {
        let level = rest.find('[').expect("a long bracket");
        let close = format!("]{}]", "=".repeat(level));
        let inner = &rest[level + 1..];
        // The first one closes it.
        let end = inner.find(&close).expect("the same bracket");
        assert_eq!(end + close.len(), inner.len(), "{text}");
        let inner = &inner[..end];
        return inner.strip_prefix('\n').unwrap_or(inner).as_bytes().to_vec();
    }
    let quote = if text.starts_with('\'') { '\'' } else { '"' };
    let inner = text.strip_prefix(quote).and_then(|text| text.strip_suffix(quote)).expect("quotes").as_bytes();
    let (mut bytes, mut at) = (Vec::new(), 0);
    while let Some(&byte) = inner.get(at) {
        at += 1;
        if byte != b'\\' {
            assert!(byte != quote as u8 && !matches!(byte, b'\n' | b'\r'), "{text}");
            bytes.push(byte);
            continue;
        }
        at += 1;
        match inner[at - 1] {
            b'z' => at += inner[at..].iter().take_while(|byte| byte.is_ascii_whitespace()).count(),
            b'0'..=b'9' => {
                let digits = inner[at - 1..].iter().take(3).take_while(|byte| byte.is_ascii_digit()).count();
                bytes.push(std::str::from_utf8(&inner[at - 1..][..digits]).unwrap().parse().unwrap());
                at += digits - 1;
            }
            byte => bytes.push(match byte {
                b'a' => 7,
                b'b' => 8,
                b't' => b'\t',
                b'n' => b'\n',
                b'v' => 11,
                b'f' => 12,
                b'r' => b'\r',
                b'"' | b'\\' => byte,
                _ => panic!("{text}"),
            }),
        }
    }
    bytes
}

/// The number that an expression of numbers gives: `-math.pi / 2`.
fn computed(text: &str) -> f64 {
    fn factor(text: &mut &str) -> f64 {
        let taken = |text: &mut &str, word| text.strip_prefix(word).map(|rest| *text = rest).is_some();
        if taken(text, "-") {
            return -factor(text);
        }
        let turns = taken(text, "math.rad");
        if taken(text, "(") {
            let inner = product(text);
            assert!(taken(text, ")"));
            return if turns { inner * (PI / 180.0) } else { inner };
        }
        if taken(text, "math.pi") {
            return PI;
        }
        if taken(text, "math.huge") {
            return f64::INFINITY;
        }
        let end = text.find([' ', ')']).unwrap_or(text.len());
        let number = text[..end].replace('_', "").parse().expect("a number");
        *text = &text[end..];
        number
    }
    fn product(text: &mut &str) -> f64 {
        let mut left = factor(text);
        while let Some(rest) = text.strip_prefix([' ']).filter(|rest| rest.starts_with(['*', '/'])) {
            let times = rest.starts_with('*');
            *text = &rest[2..];
            let right = factor(text);
            left = match times {
                true => left * right,
                // What the machine that compiles makes of it.
                false if left == 0.0 && right == 0.0 => -f64::NAN,
                false => left / right,
            };
        }
        left
    }
    let mut rest = text;
    let number = product(&mut rest);
    assert!(rest.is_empty(), "{text}");
    number
}

fn same(left: f64, right: f64) -> bool {
    left.to_bits() == right.to_bits() || left.is_nan() && right.is_nan() && left.is_sign_negative() == right.is_sign_negative()
}

/// Pseudo random bits, the same every time.
fn bits(count: usize) -> impl Iterator<Item = u64> {
    let mut state = 7u64;
    (0..count).map(move |_| {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        state ^ state >> 31
    })
}

impl Build {
    fn vector(&self, parts: [f64; 4]) -> Id {
        let at = self.0.borrow().tree.vectors.len() as u32;
        self.0.borrow_mut().tree.vectors.push(parts);
        self.add(Expr::Vector(at))
    }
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
    numbers.extend(bits(4000).map(|bits| (bits as i64 >> 14 >> (bits % 50)) as f64 * 1000.0));
    let shown = texts(|b| numbers.iter().map(|&number| b.number(number)).collect(), &Spelling::default());
    for (&number, shown) in numbers.iter().zip(&shown) {
        assert!(same(computed(shown), number), "{number:?}: {shown}");
    }
    let some = [
        "0", "-0", "1", "-1", "0.1", "1000000000000000", "1e16", "999999999999999", "1e100", "0.00001", "1e-7", "1.5e-7",
        "1.7976931348623157e308", "2.2250738585072014e-308", "1e999", "-1e999", "-(0 / 0)", "(0 / 0)", "3.141592653589793",
        "9007199254740992", "0.5", "1.2345678901234568e20",
    ];
    assert_eq!(shown[..some.len()], some);
    let whole = [0, 5, -42, 9007199254740993, i64::MAX, i64::MIN];
    let shown = texts(|b| whole.iter().map(|&number| b.add(Expr::Integer(number))).collect(), &Spelling::default());
    assert_eq!(shown, ["0i", "5i", "-42i", "9007199254740993i", "9223372036854775807i", "0x8000000000000000i"]);
}

/// A list reads as one thing: with one exact number in it none is an amount.
#[test]
fn a_list_of_numbers_is_grouped_as_a_whole() {
    let of = |b: &Build, values: &[Id]| b.items(&values.iter().map(|&value| Item { key: Key::Next, value, line: 0 }).collect::<Vec<_>>());
    let list = |numbers: &[f64]| value(|b| of(b, &numbers.iter().map(|&number| b.number(number)).collect::<Vec<_>>()));
    for (numbers, text) in [
        (&[35000.0, 61250.0, 140000.0, 218750.0][..], "{ 35000, 61250, 140000, 218750 }"),
        (&[2500.0, 12500.0, 50000.0, 100000.0], "{ 2500, 12_500, 50_000, 100_000 }"),
        (&[1000.0, 50000.0], "{ 1000, 50000 }"),
        (&[0.5, 100000.0, -20000.0], "{ 0.5, 100_000, -20_000 }"),
    ] {
        assert_eq!(list(numbers), text);
    }
    // One in the other is a list of its own.
    let nested = value(|b| of(b, &[of(b, &[b.number(123456.0), b.number(1e6)]), b.number(1e5)]));
    assert_eq!(nested, "{\n\t{ 123456, 1000000 },\n\t100_000,\n}");
}

#[test]
fn amounts_of_thousands_are_grouped() {
    let shown = |number: f64| value(|b| b.number(number));
    for (number, text) in [
        (99000.0, "99000"),
        (100000.0, "100_000"),
        (1234000.0, "1_234_000"),
        (1250000.0, "1_250_000"),
        (1234567.0, "1234567"),
        (1234500.0, "1234500"),
        (-500000.0, "-500_000"),
        (-1e6, "-1_000_000"),
        (999999999999000.0, "999_999_999_999_000"),
        (1e15, "1000000000000000"),
        // A time takes ten digits, and these are too early and too late for one.
        (1299999000.0, "1_299_999_000"),
        (1300001000.0, "1300001000"),
        (1735689000.0, "1735689000"),
        (2199999000.0, "2199999000"),
        (2200001000.0, "2_200_001_000"),
        // Beside a price of `800_000_000`.
        (1600000000.0, "1_600_000_000"),
        (2147000000.0, "2_147_000_000"),
        // Six digits, but behind the point.
        (100000.5, "100000.5"),
    ] {
        assert_eq!(shown(number), text);
    }
    assert_eq!(value(|b| b.add(Expr::Integer(100000))), "100000i");
    // A key or an id is no amount, and neither is a mask.
    let large = |b: &Build| b.number(5e6);
    assert_eq!(value(|b| b.index(b.global("t"), large(b))), "t[5000000]");
    assert_eq!(value(|b| b.index(b.global("t"), b.binary(b.global("x"), Binary::Add, large(b)))), "t[x + 5_000_000]");
    let entry = |b: &Build| b.items(&[Item { key: Key::Value(large(b)), value: large(b), line: 0 }]);
    assert_eq!(value(entry), "{ [5000000] = 5_000_000 }");
    let (id, amount) = ("5000000", "5_000_000");
    for (name, text) in [("AssetId", id), ("ID", id), ("Id", id), ("Price", amount), ("Bid", amount)] {
        assert_eq!(value(|b| b.record(&[(name, large(b))])), format!("{{ {name} = {text} }}"));
        let stored = program(|b| vec![b.assign(&[b.path(&format!("a.{name}"))], &[large(b)])]);
        assert_eq!(stored, format!("a.{name} = {text}"));
    }
    let call = |b: &Build, number: f64| b.call(b.path("bit32.band"), &[b.global("x"), b.number(number)]);
    let shown = texts(
        |b| vec![call(b, 1048575.0), call(b, 1e10)],
        &Spelling::new(false, Constructor::Create, true, &[]),
    );
    assert_eq!(shown, ["bit32.band(x, 0xFFFFF)", "bit32.band(x, 10000000000)"]);
    assert_eq!(value(|b| call(b, 1e6)), "bit32.band(x, 1_000_000)");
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
        "<a href=\"\\x\">",
    ]
    .iter()
    .map(|text| text.as_bytes().to_vec())
    .collect();
    strings.insert(8, vec![b'a', 0xff, b'b', 7, b'1']);
    strings.extend((0..=255u8).flat_map(|first| (0..=255u8).map(move |second| vec![first, second])));
    strings.extend((0..256).map(|length| bits(length).map(|bits| (bits >> 32) as u8).collect()));
    let shown = texts(|b| strings.iter().map(|text| b.string(text)).collect(), &Spelling::default());
    let some = [
        r#""đăng nhập 7 ngày - ô_ngày_giờ ✓""#,
        r#""café\n1""#,
        r#""界\194\1337\194\1598é""#,
        r#""\0\f\t\r\n\"\\'0""#,
        r#""it's""#,
        r#""a\1271""#,
        r#""""#,
        r#"'<a href="\\x">'"#,
        r#""a\255b\0071""#,
    ];
    assert_eq!(shown[..9], some);
    for (text, shown) in strings.iter().zip(&shown) {
        assert_eq!(unquoted(shown), *text, "{shown}");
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
        assert_eq!(unquoted(shown), *text, "{shown}");
    }
    // Only so many signs are looked for.
    assert_eq!(shown.iter().position(|shown| !shown.starts_with('[')), Some(shown.len() - 1));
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
    assert_eq!(unquoted(&text), data);
    assert_eq!(value(|b| b.string([b' '; 540])).lines().count(), 1);
    // Tried on the line of the call, where it cannot stay.
    let call = value(|b| b.call(b.global("f"), &[b.string([0; 300]), b.number(1.0)]));
    assert!(call.starts_with("f(\n\t\"\\0\\0") && call.ends_with("\",\n\t1\n)"));
    // It would fit there as text, but does not read as such.
    let leaves = format!("\0{}", "🌿".repeat(64));
    let call = value(|b| b.call(b.global("f"), &[b.string(&leaves), b.number(1.0)]));
    assert!(call.starts_with("f(\"\\0\\240\\159"), "{call}");
}

#[test]
fn spelled_numbers_give_the_same_bits() {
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
    numbers.extend(bits(2000).map(|bits| 1.0 / (bits >> 40 & 0xFFFFF) as f64).filter(|number| number.is_finite()));
    for math in [true, false] {
        let spelling = Spelling::new(math, Constructor::Create, false, &numbers);
        let alone = texts(|b| numbers.iter().map(|&number| b.number(number)).collect(), &spelling);
        let beside = texts(
            |b| numbers.iter().map(|&number| b.binary(b.global("x"), Binary::Mul, b.number(number))).collect(),
            &spelling,
        );
        for (at, &number) in numbers.iter().enumerate() {
            let factor = beside[at].strip_prefix("x * ").expect("the product");
            let whole = !factor.contains(' ') || factor.starts_with('(') && factor.ends_with(')');
            assert!(whole && same(computed(factor), number), "{number:?}: {}", beside[at]);
            assert!(same(computed(&alone[at]), number), "{number:?}: {}", alone[at]);
            assert!(math || !alone[at].contains("math") && !factor.contains("math"), "{factor}");
        }
    }
}

/// Every half of a degree up to two turns, and every turn up to a hundred, also
/// where it is the one number of the program.
#[test]
fn an_angle_is_told_from_a_decimal() {
    let degrees = (1..=1440).map(|half| f64::from(half) / 2.0 * (PI / 180.0));
    let turns = (1..=100).map(|turns| f64::from(turns) * PI);
    for number in degrees.chain(turns).flat_map(|angle| [angle, -angle]).chain([180.0 / PI]) {
        let spelling = Spelling::new(true, Constructor::Create, false, &[number]);
        let shown = texts(|b| vec![b.number(number)], &spelling).remove(0);
        assert!(shown.contains("math."), "{number:?}: {shown}");
    }
}

#[test]
fn fractions_take_the_denominator_the_source_had() {
    let over = |numbers: &[f64], number: f64| {
        texts(|b| vec![b.number(number)], &Spelling::new(false, Constructor::Create, false, numbers))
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
    // One part of many, but not two, and not where the decimal is short.
    assert_eq!(alone(1.0 / 1300.0), "1 / 1300");
    assert_eq!(alone(-1.0 / 4500.0), "-1 / 4500");
    assert_eq!(alone(1.0 / 347500.0), "1 / 347500");
    assert_eq!(alone(1.0 / 375000.0), "1 / 375_000");
    assert_eq!(alone(1.0 / 999999.0), "1 / 999999");
    assert_eq!(alone(1.0 / 1000001.0), "9.99999000001e-7");
    assert_eq!(alone(2.0 / 4501.0), "0.00044434570095534326");
    assert_eq!(alone(f64::from_bits((1.0f64 / 4500.0).to_bits() + 1)), "0.00022222222222222226");
    assert_eq!(alone(1.0 / 4096.0), "0.000244140625");
    assert_eq!(alone(1e-6), "1e-6");
    // Other fractions of the program keep theirs.
    assert_eq!(over(&[1.0 / 4500.0, 1.0 / 9000.0, 8.0 / 11.0], 8.0 / 11.0), "8 / 11");
}

/// A spelling is an expression: it groups, and a line may go on behind it.
#[test]
fn spellings_get_the_parentheses_they_need() {
    let spelling = Spelling::new(true, Constructor::Create, false, &[8.0 / 11.0, 1.0 / 3.0]);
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
    let spelling = Spelling::new(false, Constructor::Create, true, &[]);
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
        texts(|b| vec![b.vector(parts)], &Spelling::new(math, vector, false, &[])).remove(0)
    };
    use Constructor::*;
    assert_eq!(shown([0.1, 1.0, -0.0, 0.0], Create, false), "vector.create(0.1, 1, -0)");
    assert_eq!(shown([0.1, f64::INFINITY, 2.0, 0.0], Vector3, true), "Vector3.new(0.1, math.huge, 2)");
    assert_eq!(shown([1.0, f64::NEG_INFINITY, 2.0, 0.0], Create, false), "vector.create(1, -1e999, 2)");
    assert_eq!(shown([1.0, 2.0, 3.0, 4.0], Create, false), "vector.create(1, 2, 3, 4)");
    // The compiler folds the sign of a whole vector into its parts.
    assert_eq!(shown([-0.0, -10.0, -0.0, 0.0], Vector3, false), "-Vector3.new(0, 10, 0)");
    assert_eq!(shown([-1.0, -10.0, -3.0, 0.0], Vector3, false), "Vector3.new(-1, -10, -3)");
    assert_eq!(shown([1e-7, 1e10, 16777216.0, 0.0], Vector3, false), "Vector3.new(1e-7, 10_000_000_000, 16777216)");
    assert_eq!(shown([f64::NAN, 1.0, 2.0, 0.0], Vector3, false), "Vector3.new(-(0 / 0), 1, 2)");
}

#[test]
fn a_vector_the_library_names_has_that_name() {
    let vector3 = Spelling::new(false, Constructor::Vector3, false, &[]);
    let shown = |build: &dyn Fn(&Build) -> Id| texts(|b| vec![build(b)], &vector3).remove(0);
    for (parts, name) in [
        ([0.0, 0.0, 0.0], "zero"),
        ([1.0, 1.0, 1.0], "one"),
        ([1.0, 0.0, 0.0], "xAxis"),
        ([0.0, 1.0, 0.0], "yAxis"),
        ([0.0, 0.0, 1.0], "zAxis"),
    ] {
        let [x, y, z] = parts;
        let name = format!("Vector3.{name}");
        assert_eq!(shown(&|b| b.vector([x, y, z, 0.0])), name);
        assert_eq!(value(|b| b.vector([x, y, z, 0.0])), format!("vector.create({x}, {y}, {z})"));
        assert_eq!(shown(&|b| b.vector([x, y, z, 1.0])), format!("vector.create({x}, {y}, {z}, 1)"));
        // Where a name stands a path does, and a call.
        assert_eq!(shown(&|b| b.field(b.vector([x, y, z, 0.0]), "X")), format!("{name}.X"));
        assert_eq!(shown(&|b| b.method(b.vector([x, y, z, 0.0]), "Dot", &[b.global("up")])), format!("{name}:Dot(up)"));
        assert_eq!(shown(&|b| b.call(b.global("f"), &[b.vector([x, y, z, 0.0])])), format!("f({name})"));
        assert_eq!(shown(&|b| b.binary(b.vector([x, y, z, 0.0]), Binary::Mul, b.global("x"))), format!("{name} * x"));
        // `-0` is another number.
        for at in 0..3 {
            let mut parts = [x, y, z, 0.0];
            parts[at] = if parts[at] == 0.0 { -0.0 } else { -1.0 };
            let [x, y, z, _] = parts;
            assert_eq!(shown(&|b| b.vector(parts)), format!("Vector3.new({x}, {y}, {z})"));
        }
        // The sign of the whole one was folded into every part.
        let negative = |b: &Build| b.vector([-x, -y, -z, 0.0]);
        if name == "Vector3.one" {
            assert_eq!(shown(&negative), "Vector3.new(-1, -1, -1)");
            continue;
        }
        assert_eq!(shown(&negative), format!("-{name}"));
        assert_eq!(shown(&|b| b.field(negative(b), "X")), format!("(-{name}).X"));
        assert_eq!(shown(&|b| b.binary(b.global("x"), Binary::Sub, negative(b))), format!("x - -{name}"));
        assert_eq!(shown(&|b| b.unary(Unary::Minus, negative(b))), format!("-(-{name})"));
    }
    assert_eq!(shown(&|b| b.field(b.vector([4.0, 1.0, 2.0, 0.0]), "X")), "Vector3.new(4, 1, 2).X");
    // The name may be called, as the bracket of the constructor.
    let b = Build::default();
    let body = [
        b.assign(&[b.global("x")], &[b.vector([0.0; 4])]),
        b.run(b.call(b.or(&[b.global("f"), b.global("g")]), &[])),
    ];
    assert_eq!(b.spelled(&body, &vector3), "x = Vector3.zero;\n(f or g)()");
}
