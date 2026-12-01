//! Hostile input for the parsers of outside data (tests only): what a
//! command, a file or a server could hand over cut short, with lines or
//! fields missing, with the wrong kinds of values, as garbage, or huge.
//! A parser given any of it must return something, never panic.

use serde_json::{Map, Value, json};

/// Every bad variant of `sample`, a realistic input: `sample` itself, empty
/// and blank input, `sample` cut short at every character, each line left
/// out, each line cut in half, with its digits made letters or its letters
/// made digits, its separators doubled or dropped, garbage, and huge input.
pub fn texts(sample: &str) -> Vec<String> {
    let mut out: Vec<String> = ["", " ", "\n", "\n\n\n", "\t", "\0", "\u{feff}", "\r\n"].iter().map(|s| s.to_string()).collect();
    out.push(sample.to_string());
    // Cut short anywhere, as a file being written or a command killed.
    out.extend(sample.char_indices().map(|(at, _)| sample[..at].to_string()));
    let lines: Vec<&str> = sample.lines().collect();
    for (index, line) in lines.iter().enumerate() {
        let with = |replacement: String| {
            let mut copy: Vec<String> = lines.iter().map(|line| line.to_string()).collect();
            copy[index] = replacement;
            copy.join("\n")
        };
        out.push(lines.iter().enumerate().filter(|(other, _)| *other != index).map(|(_, line)| *line).collect::<Vec<_>>().join("\n"));
        let half = line.char_indices().nth(line.chars().count() / 2).map_or(0, |(at, _)| at);
        out.push(with(line[..half].to_string()));
        out.push(with(line.chars().map(|c| if c.is_ascii_digit() { 'x' } else { c }).collect()));
        out.push(with(line.chars().map(|c| if c.is_alphabetic() { '9' } else { c }).collect()));
        out.push(with(line.chars().map(|c| if c.is_ascii_digit() { '9' } else { c }).collect::<String>().replace("9", "99999999999999999999999")));
        out.push(with(format!("{line}{line}{line}")));
        for separator in [":", "=", ",", "\t", " ", "\"", "{", "}", "(", ")", "[", "]", "/", "\\", "*", "."] {
            if line.contains(separator) {
                out.push(with(line.replace(separator, "")));
                out.push(with(line.replace(separator, &separator.repeat(3))));
            }
        }
        out.push(with(format!("{line}é漢字🎮\u{200b}\u{0301}")));
        out.push(with(String::new()));
    }
    // Garbage: the same each run.
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    for length in [1, 7, 64, 300, 2000] {
        let bytes: Vec<u8> = (0..length)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 24) as u8
            })
            .collect();
        out.push(String::from_utf8_lossy(&bytes).into_owned());
        out.push(bytes.iter().map(|b| (b % 95 + 32) as char).collect());
    }
    out.extend(huge(sample));
    out
}

/// Huge input: `sample` over and over, one endless line, deep nesting.
pub fn huge(sample: &str) -> Vec<String> {
    let mut many = String::new();
    while many.len() < 2_000_000 {
        many.push_str(sample);
        many.push('\n');
    }
    vec![
        many,
        "a".repeat(1_000_000),
        "{".repeat(200_000),
        "[".repeat(200_000),
        "(".repeat(200_000),
        "\"".repeat(200_000),
        "\\".repeat(200_000),
        "\n".repeat(200_000),
        ":".repeat(200_000),
    ]
}

/// Every bad variant of the JSON `sample`: each value anywhere in it
/// replaced by each wrong kind of value or left out, plus the variants of
/// its text that still parse.
pub fn values(sample: &Value) -> Vec<Value> {
    let mut out = vec![sample.clone(), Value::Null, json!([]), json!({}), json!(""), json!(0), json!([sample.clone()])];
    let wrong = || {
        vec![
            Value::Null,
            json!(true),
            json!(-1),
            json!(u64::MAX),
            json!(1e300),
            json!(-0.5),
            json!(""),
            json!("x".repeat(100_000)),
            json!("é漢字🎮"),
            json!([]),
            json!([null, 1, "a"]),
            json!({}),
            json!({"": null}),
        ]
    };
    variants(sample, &mut |replaced| out.push(replaced), &wrong);
    out.extend(texts(&sample.to_string()).iter().filter_map(|text| serde_json::from_str(text).ok()));
    // Deep nesting that still parses.
    let mut deep = json!(1);
    for _ in 0..100 {
        deep = json!({ "Items": [deep] });
    }
    out.push(deep);
    out
}

/// Calls `found` with copies of `value`, each with one value somewhere in
/// it replaced by each of `wrong`, or (in an object) left out.
fn variants(value: &Value, found: &mut dyn FnMut(Value), wrong: &dyn Fn() -> Vec<Value>) {
    for replacement in wrong() {
        found(replacement);
    }
    match value {
        Value::Object(map) => {
            for key in map.keys() {
                let mut without: Map<String, Value> = map.clone();
                without.remove(key);
                found(Value::Object(without));
                variants(&map[key], &mut |inner| {
                    let mut copy = map.clone();
                    copy.insert(key.clone(), inner);
                    found(Value::Object(copy));
                }, wrong);
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                variants(item, &mut |inner| {
                    let mut copy = items.clone();
                    copy[index] = inner;
                    found(Value::Array(copy));
                }, wrong);
            }
        }
        _ => {}
    }
}

/// Bytes: every text variant of `sample`, and raw bytes that are not text.
pub fn bytes(sample: &[u8]) -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = (0..=sample.len()).map(|at| sample[..at].to_vec()).collect();
    out.extend(texts(&String::from_utf8_lossy(sample)).into_iter().map(String::into_bytes));
    out.push(vec![0xff; 4096]);
    out.push(vec![0; 4096]);
    out.push(vec![0x80, 0xc0, 0xe0, 0xf0, 0xf8]);
    out
}
