//! The PHP twin's encodings, reproduced byte for byte: `json_encode` (pretty and compact, with
//! non-ASCII escaped as `\uXXXX` and PHP's float forms), `rawurlencode`, `http_build_query`
//! (RFC 3986), `var_export` for strings, `(int)` casts, `FILTER_VALIDATE_BOOL` and
//! `Str::plural` (Laravel's pluralizer on Doctrine's English rules). The goldens pin them.

use std::fmt::Write as _;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

/// `json_encode($value, JSON_UNESCAPED_SLASHES)` (+ `JSON_PRETTY_PRINT` when `pretty`).
pub(crate) fn json_encode(value: &Value, pretty: bool) -> String {
    let mut out = String::new();
    write_value(&mut out, value, pretty, false, 0);
    out
}

/// `json_encode($value)` with PHP's default escaped slashes (`\/`), compact.
pub(crate) fn json_encode_escaped(value: &Value) -> String {
    let mut out = String::new();
    write_value(&mut out, value, false, true, 0);
    out
}

fn indent(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push_str("    ");
    }
}

fn write_value(out: &mut String, value: &Value, pretty: bool, slashes: bool, depth: usize) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => {
            if let Some(int) = number.as_i64() {
                let _ = write!(out, "{int}");
            } else if let Some(int) = number.as_u64() {
                let _ = write!(out, "{int}");
            } else {
                out.push_str(&float_to_string(number.as_f64().unwrap_or(0.0)));
            }
        }
        Value::String(string) => write_string(out, string, slashes),
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                if pretty {
                    out.push('\n');
                    indent(out, depth + 1);
                }
                write_value(out, item, pretty, slashes, depth + 1);
            }
            if pretty {
                out.push('\n');
                indent(out, depth);
            }
            out.push(']');
        }
        Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (index, (key, item)) in map.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                if pretty {
                    out.push('\n');
                    indent(out, depth + 1);
                }
                write_string(out, key, slashes);
                out.push(':');
                if pretty {
                    out.push(' ');
                }
                write_value(out, item, pretty, slashes, depth + 1);
            }
            if pretty {
                out.push('\n');
                indent(out, depth);
            }
            out.push('}');
        }
    }
}

fn write_string(out: &mut String, string: &str, slashes: bool) {
    out.push('"');
    for character in string.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '/' if slashes => out.push_str("\\/"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            character if u32::from(character) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", u32::from(character));
            }
            character if character.is_ascii() => out.push(character),
            character => {
                let mut units = [0_u16; 2];
                for unit in character.encode_utf16(&mut units) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
        }
    }
    out.push('"');
}

/// A float as PHP 8 prints it with `serialize_precision = -1`: the shortest digits that read
/// back the same, in exponent form (`1.0e+25`, `1.5e-5`) outside `1e-4 .. 1e17`.
pub(crate) fn float_to_string(value: f64) -> String {
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0".to_owned()
        } else {
            "0".to_owned()
        };
    }
    if !value.is_finite() {
        return if value.is_nan() {
            "NAN".to_owned()
        } else if value > 0.0 {
            "INF".to_owned()
        } else {
            "-INF".to_owned()
        };
    }
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((scientific.as_str(), "0"));
    let exponent: i64 = exponent.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let sign = if value < 0.0 { "-" } else { "" };
    let point = exponent + 1;
    let length = i64::try_from(digits.len()).unwrap_or(i64::MAX);
    if !(-3..=17).contains(&point) {
        let (first, rest) = digits.split_at(1);
        let rest = if rest.is_empty() { "0" } else { rest };
        let exponent_sign = if exponent < 0 { '-' } else { '+' };
        return format!("{sign}{first}.{rest}e{exponent_sign}{}", exponent.abs());
    }
    if point <= 0 {
        let zeros = "0".repeat(usize::try_from(-point).unwrap_or(0));
        return format!("{sign}0.{zeros}{digits}");
    }
    if point >= length {
        let zeros = "0".repeat(usize::try_from(point - length).unwrap_or(0));
        return format!("{sign}{digits}{zeros}");
    }
    let (whole, fraction) = digits.split_at(usize::try_from(point).unwrap_or(0));
    format!("{sign}{whole}.{fraction}")
}

/// PHP's `(string)` cast of a decoded JSON scalar (`true` → `1`, `false` → an empty string).
pub(crate) fn scalar_to_string(value: &Value) -> Option<String> {
    match value {
        Value::String(string) => Some(string.clone()),
        Value::Bool(flag) => Some(if *flag { "1".to_owned() } else { String::new() }),
        Value::Number(number) => Some(number_to_string(number)),
        _ => None,
    }
}

fn number_to_string(number: &serde_json::Number) -> String {
    if let Some(int) = number.as_i64() {
        int.to_string()
    } else if let Some(int) = number.as_u64() {
        int.to_string()
    } else {
        float_to_string(number.as_f64().unwrap_or(0.0))
    }
}

/// PHP's `get_debug_type` of a decoded JSON value.
pub(crate) fn debug_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(number) if number.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "string",
        Value::Array(_) | Value::Object(_) => "array",
    }
}

/// PHP's `var_export` of a string: single-quoted, with `\` and `'` escaped.
pub(crate) fn var_export(value: &str) -> String {
    let escaped = value
        .replace('\\', "\\\\")
        .replace('\'', "\\'")
        .replace('\0', "' . \"\\0\" . '");
    format!("'{escaped}'")
}

/// PHP's `rawurlencode` (RFC 3986: everything but `A-Za-z0-9-._~` is escaped).
pub(crate) fn rawurlencode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// PHP's `rawurldecode`.
pub(crate) fn rawurldecode(value: &str) -> String {
    percent_encoding::percent_decode_str(value)
        .decode_utf8_lossy()
        .into_owned()
}

/// PHP's `(int)` cast of a string: leading whitespace, an optional sign, then digits.
pub(crate) fn intval(value: &str) -> i64 {
    let trimmed = value.trim_start_matches([' ', '\t', '\n', '\r', '\u{b}', '\u{c}']);
    let (negative, rest) = match trimmed.as_bytes().first() {
        Some(b'-') => (true, &trimmed[1..]),
        Some(b'+') => (false, &trimmed[1..]),
        _ => (false, trimmed),
    };
    let mut result: i64 = 0;
    for byte in rest.bytes() {
        if !byte.is_ascii_digit() {
            break;
        }
        let digit = i64::from(byte - b'0');
        result = if negative {
            result.saturating_mul(10).saturating_sub(digit)
        } else {
            result.saturating_mul(10).saturating_add(digit)
        };
    }
    result
}

/// PHP's `is_numeric` for a string.
pub(crate) fn is_numeric(value: &str) -> bool {
    static NUMERIC: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r"^[ \t\n\r\x0B\x0C]*[+-]?(\d+(\.\d*)?|\.\d+)([eE][+-]?\d+)?[ \t\n\r\x0B\x0C]*$").ok()
    });
    NUMERIC.as_ref().is_some_and(|numeric| numeric.is_match(value))
}

/// `is_numeric($value) ? (int) $value : null` for a decoded JSON value.
pub(crate) fn numeric_int(value: &Value) -> Option<i64> {
    match value {
        #[allow(clippy::cast_possible_truncation)] // PHP's (int) cast truncates the same way.
        Value::Number(number) => number.as_i64().or_else(|| number.as_f64().map(|float| float as i64)),
        Value::String(string) if is_numeric(string) => {
            if string.contains(['.', 'e', 'E']) {
                #[allow(clippy::cast_possible_truncation)] // As PHP's (int) of a numeric float string.
                string.trim().parse::<f64>().ok().map(|float| float as i64)
            } else {
                Some(intval(string))
            }
        }
        _ => None,
    }
}

/// PHP's `(int)` cast of a decoded JSON value.
pub(crate) fn int_cast(value: &Value) -> i64 {
    match value {
        Value::Null => 0,
        Value::Bool(flag) => i64::from(*flag),
        Value::String(string) => numeric_int(value).unwrap_or_else(|| intval(string)),
        Value::Number(_) => numeric_int(value).unwrap_or(0),
        Value::Array(items) => i64::from(!items.is_empty()),
        Value::Object(map) => i64::from(!map.is_empty()),
    }
}

/// PHP's `(bool)` cast of a decoded JSON value.
pub(crate) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|float| float != 0.0),
        Value::String(string) => !string.is_empty() && string != "0",
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// PHP's `trim` with its default characters (` \t\n\r\0\x0B`).
pub(crate) fn trim(value: &str) -> &str {
    value.trim_matches([' ', '\t', '\n', '\r', '\0', '\u{b}'])
}

/// `filter_var($value, FILTER_VALIDATE_BOOL, FILTER_NULL_ON_FAILURE)` for a string.
pub(crate) fn filter_bool(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "on" | "yes" => Some(true),
        "0" | "false" | "off" | "no" | "" => Some(false),
        _ => None,
    }
}

/// Laravel's `Str::plural` of a lower-case word (Doctrine's English inflector).
pub(crate) fn plural(word: &str) -> String {
    static LAST_ALNUM: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"^(.*)[A-Za-z0-9\x{0080}-\x{FFFF}]$").ok());
    if matches!(word, "recommended" | "related") || !LAST_ALNUM.as_ref().is_some_and(|regex| regex.is_match(word)) {
        return word.to_owned();
    }
    let lower = word.to_lowercase();
    if UNINFLECTED.as_ref().is_some_and(|regex| regex.is_match(&lower)) {
        return lower;
    }
    if let Some((_, plural)) = IRREGULAR.iter().find(|(singular, _)| *singular == lower) {
        return (*plural).to_owned();
    }
    for (pattern, replacement) in RULES.iter() {
        if pattern.is_match(&lower) {
            return pattern.replace(&lower, *replacement).into_owned();
        }
    }
    lower
}

static UNINFLECTED: LazyLock<Option<Regex>> = LazyLock::new(|| {
    let patterns = [
        r"\w+media",
        "advice",
        "aircraft",
        "amoyese",
        "art",
        "audio",
        "baggage",
        "bison",
        "borghese",
        "bream",
        "breeches",
        "britches",
        "buffalo",
        "butter",
        "cantus",
        "carp",
        "cattle",
        "chassis",
        "clippers",
        "clothing",
        "coal",
        "cod",
        "coitus",
        "compensation",
        "congoese",
        "contretemps",
        "coreopsis",
        "corps",
        "cotton",
        "data",
        "debris",
        "deer",
        "diabetes",
        "djinn",
        "education",
        "eland",
        "elk",
        "emoji",
        "equipment",
        "evidence",
        "faroese",
        "feedback",
        "fish",
        "flounder",
        "flour",
        "foochowese",
        "food",
        "furniture",
        "gallows",
        "genevese",
        "genoese",
        "gilbertese",
        "gold",
        "headquarters",
        "herpes",
        "hijinks",
        "homework",
        "hottentotese",
        "impatience",
        "information",
        "innings",
        "jackanapes",
        "jeans",
        "jedi",
        "kin",
        "kiplingese",
        "knowledge",
        "kongoese",
        "leather",
        "love",
        "lucchese",
        "luggage",
        "mackerel",
        "Maltese",
        "management",
        "metadata",
        "mews",
        "money",
        "moose",
        "mumps",
        "music",
        "nankingese",
        "news",
        "nexus",
        "niasese",
        "nutrition",
        "offspring",
        "oil",
        "patience",
        "pekingese",
        "piedmontese",
        "pincers",
        "pistoiese",
        "plankton",
        "pliers",
        "pokemon",
        "police",
        "polish",
        "portuguese",
        "proceedings",
        "progress",
        "rabies",
        "rain",
        "research",
        "rhinoceros",
        "rice",
        "salmon",
        "sand",
        "sarawakese",
        "scissors",
        "sea[- ]bass",
        "series",
        "shavese",
        "shears",
        "sheep",
        "siemens",
        "silk",
        "sms",
        "soap",
        "social media",
        "spam",
        "species",
        "staff",
        "sugar",
        "swine",
        "talent",
        "toothpaste",
        "traffic",
        "travel",
        "trousers",
        "trout",
        "tuna",
        "us",
        "vermontese",
        "vinegar",
        "weather",
        "wenchowese",
        "wheat",
        "whiting",
        "wildebeest",
        "wood",
        "wool",
        "yengeese",
        "people",
        "trivia",
        r"\w+ware$",
        "media",
    ];
    Regex::new(&format!("(?i)^(?:{})$", patterns.join("|"))).ok()
});

static IRREGULAR: &[(&str, &str)] = &[
    ("abuse", "abuses"),
    ("alga", "algae"),
    ("atlas", "atlases"),
    ("avalanche", "avalanches"),
    ("axis", "axes"),
    ("axe", "axes"),
    ("beef", "beefs"),
    ("blouse", "blouses"),
    ("brother", "brothers"),
    ("brownie", "brownies"),
    ("cache", "caches"),
    ("cafe", "cafes"),
    ("canvas", "canvases"),
    ("cave", "caves"),
    ("chateau", "chateaux"),
    ("child", "children"),
    ("cookie", "cookies"),
    ("corpus", "corpuses"),
    ("cow", "cows"),
    ("criterion", "criteria"),
    ("curriculum", "curricula"),
    ("curve", "curves"),
    ("demo", "demos"),
    ("die", "dice"),
    ("domino", "dominoes"),
    ("echo", "echoes"),
    ("emphasis", "emphases"),
    ("epoch", "epochs"),
    ("foe", "foes"),
    ("foot", "feet"),
    ("fungus", "fungi"),
    ("ganglion", "ganglions"),
    ("gas", "gases"),
    ("genie", "genies"),
    ("genus", "genera"),
    ("goose", "geese"),
    ("graffito", "graffiti"),
    ("grave", "graves"),
    ("hippopotamus", "hippopotami"),
    ("hoax", "hoaxes"),
    ("hoof", "hoofs"),
    ("human", "humans"),
    ("iris", "irises"),
    ("larva", "larvae"),
    ("leaf", "leaves"),
    ("lens", "lenses"),
    ("loaf", "loaves"),
    ("man", "men"),
    ("medium", "media"),
    ("memorandum", "memoranda"),
    ("money", "monies"),
    ("mongoose", "mongooses"),
    ("motto", "mottoes"),
    ("move", "moves"),
    ("mythos", "mythoi"),
    ("neurosis", "neuroses"),
    ("niche", "niches"),
    ("niveau", "niveaux"),
    ("nucleus", "nuclei"),
    ("numen", "numina"),
    ("nursery", "nurseries"),
    ("oasis", "oases"),
    ("occiput", "occiputs"),
    ("octopus", "octopuses"),
    ("opus", "opuses"),
    ("ox", "oxen"),
    ("passerby", "passersby"),
    ("penis", "penises"),
    ("person", "people"),
    ("plateau", "plateaux"),
    ("runner-up", "runners-up"),
    ("safe", "safes"),
    ("save", "saves"),
    ("sex", "sexes"),
    ("sieve", "sieves"),
    ("soliloquy", "soliloquies"),
    ("son-in-law", "sons-in-law"),
    ("stadium", "stadiums"),
    ("syllabus", "syllabi"),
    ("testis", "testes"),
    ("thief", "thieves"),
    ("tooth", "teeth"),
    ("tornado", "tornadoes"),
    ("trilby", "trilbys"),
    ("turf", "turfs"),
    ("valve", "valves"),
    ("volcano", "volcanoes"),
    ("wave", "waves"),
    ("zombie", "zombies"),
];

static RULES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    [
        ("(s)tatus$", "${1}${2}tatuses"),
        ("(quiz)$", "${1}zes"),
        ("^(ox)$", "${1}${2}en"),
        ("([m|l])ouse$", "${1}ice"),
        ("(matr|vert|ind)(ix|ex)$", "${1}ices"),
        ("(x|ch|ss|sh)$", "${1}es"),
        ("([^aeiouy]|qu)y$", "${1}ies"),
        ("(hive|gulf)$", "${1}s"),
        ("(?:([^f])fe|([lr])f)$", "${1}${2}ves"),
        ("sis$", "ses"),
        ("([ti])um$", "${1}a"),
        ("(tax)on$", "${1}a"),
        ("(c)riterion$", "${1}riteria"),
        ("(p)erson$", "${1}eople"),
        ("(m)an$", "${1}en"),
        ("(c)hild$", "${1}hildren"),
        ("(f)oot$", "${1}eet"),
        ("(buffal|her|potat|tomat|volcan)o$", "${1}${2}oes"),
        (
            "(alumn|bacill|cact|foc|fung|nucle|radi|stimul|syllab|termin|vir)us$",
            "${1}i",
        ),
        ("us$", "uses"),
        ("(alias)$", "${1}es"),
        ("(analys|ax|cris|test|thes)is$", "${1}es"),
        ("s$", "s"),
        ("^$", ""),
        ("$", "s"),
    ]
    .into_iter()
    .filter_map(|(pattern, replacement)| {
        Regex::new(&format!("(?i){pattern}"))
            .ok()
            .map(|regex| (regex, replacement))
    })
    .collect()
});

/// `Str::headline` for an identifier-like case name (`StrategicMerge` → `Strategic Merge`).
pub(crate) fn headline(name: &str) -> String {
    let mut out = String::new();
    for (index, character) in name.chars().enumerate() {
        if index > 0 && character.is_uppercase() {
            out.push(' ');
        }
        out.push(character);
    }
    out
}

/// Laravel's `Arr::get` with a dotted path on a decoded JSON value.
pub(crate) fn data_get<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    if path.is_empty() {
        return Some(value);
    }
    let mut current = value;
    for segment in path.split('.') {
        current = match current {
            Value::Object(map) => map.get(segment)?,
            Value::Array(items) => items.get(segment.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(current)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn floats_print_like_php() {
        assert_eq!(float_to_string(1.0), "1");
        assert_eq!(float_to_string(0.5), "0.5");
        assert_eq!(float_to_string(1.0e25), "1.0e+25");
        assert_eq!(float_to_string(1.5e-5), "1.5e-5");
        assert_eq!(float_to_string(0.0001), "0.0001");
        assert_eq!(float_to_string(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(float_to_string(-2.5), "-2.5");
        assert_eq!(float_to_string(1.0e17), "1.0e+17");
        assert_eq!(float_to_string(1.0e16), "10000000000000000");
        assert_eq!(float_to_string(-0.0), "-0");
    }

    #[test]
    fn json_matches_php() {
        let value = json!({"a": "é/😀\u{1f}", "b": [], "c": {}, "d": [1, 2.5]});
        assert_eq!(
            json_encode(&value, false),
            r#"{"a":"\u00e9/\ud83d\ude00\u001f","b":[],"c":{},"d":[1,2.5]}"#
        );
        assert_eq!(json_encode_escaped(&json!("a/b")), r#""a\/b""#);
        assert_eq!(
            json_encode(&json!({"a": [1]}), true),
            "{\n    \"a\": [\n        1\n    ]\n}"
        );
    }

    #[test]
    fn casts_match_php() {
        assert_eq!(intval(" 42abc"), 42);
        assert_eq!(intval("-7"), -7);
        assert_eq!(intval("abc"), 0);
        assert!(is_numeric("3"));
        assert!(is_numeric(" 1.5e3"));
        assert!(!is_numeric("many"));
        assert_eq!(filter_bool("Yes"), Some(true));
        assert_eq!(filter_bool("maybe"), None);
        assert_eq!(var_export("it's"), r"'it\'s'");
        assert_eq!(headline("StrategicMerge"), "Strategic Merge");
        assert_eq!(numeric_int(&json!("3")), Some(3));
        assert_eq!(numeric_int(&json!(2.9)), Some(2));
        assert_eq!(scalar_to_string(&json!(false)), Some(String::new()));
    }
}
