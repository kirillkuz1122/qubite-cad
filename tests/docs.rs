//! Сверка документации с кодом: таблица MCP-инструментов и список типов фич
//! в `docs/MCP.md`, список команд в `docs/USAGE.md`, баланс markdown-блоков.

use std::collections::BTreeSet;

const MCP_DOC: &str = include_str!("../docs/MCP.md");
const USAGE_DOC: &str = include_str!("../docs/USAGE.md");
const README_DOC: &str = include_str!("../README.md");
const TOOLS_RS: &str = include_str!("../src/mcp/tools.rs");
const CLI_RS: &str = include_str!("../src/cli.rs");

/// Секция markdown от заголовка `heading` до следующего `## `.
fn section_after<'a>(doc: &'a str, heading: &str) -> &'a str {
    let start = doc
        .find(heading)
        .unwrap_or_else(|| panic!("в документе нет заголовка {heading}"));
    let rest = &doc[start + heading.len()..];
    match rest.find("\n## ") {
        Some(end) => &rest[..end],
        None => rest,
    }
}

/// Имена инструментов из `TOOL_NAMES` в `src/mcp/tools.rs`.
fn tool_names_from_source() -> Vec<String> {
    let start = TOOLS_RS
        .find("pub const TOOL_NAMES")
        .expect("в tools.rs нет TOOL_NAMES");
    let rest = &TOOLS_RS[start..];
    let end = rest.find("];").expect("не найден конец TOOL_NAMES");
    rest[..end]
        .split('"')
        .skip(1)
        .step_by(2)
        .map(str::to_string)
        .collect()
}

/// Имена инструментов из таблицы `## Инструменты` в `docs/MCP.md`.
fn mcp_tool_table() -> Vec<String> {
    section_after(MCP_DOC, "## Инструменты")
        .lines()
        .filter_map(|line| {
            let rest = line.trim().strip_prefix("| `")?;
            let end = rest.find('`')?;
            Some(rest[..end].to_string())
        })
        .collect()
}

/// Ask the compiled Serde deserializer for the public wire tags it supports.
/// This includes tuple, unit and struct variants and respects explicit renames,
/// without relying on source layout or parsing a formatted error message.
fn wire_types<T: serde::de::DeserializeOwned>() -> &'static [&'static str] {
    use serde::de::{Error, value::MapDeserializer};
    use std::fmt;

    #[derive(Debug)]
    struct Expected(&'static [&'static str]);
    impl fmt::Display for Expected {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "expected an unknown wire tag, got {:?}", self.0)
        }
    }
    impl std::error::Error for Expected {}
    impl Error for Expected {
        fn custom<D: fmt::Display>(msg: D) -> Self {
            panic!("unexpected deserialization error: {msg}")
        }
        fn unknown_variant(_: &str, variants: &'static [&'static str]) -> Self {
            Self(variants)
        }
    }
    let input = [("type", "<unknown tag for documentation test>")];
    match T::deserialize(MapDeserializer::<_, Expected>::new(input.into_iter())) {
        Err(e) => e.0,
        Ok(_) => panic!("unknown wire tag was not rejected"),
    }
}

#[test]
fn wire_types_include_unit_tuple_and_struct_variants_by_their_serde_names() {
    #[derive(serde::Deserialize)]
    #[serde(tag = "type", rename_all = "snake_case")]
    enum Fixture {
        PlainUnit,
        #[serde(rename = "custom_tuple")]
        Tuple(()),
        NamedFields {},
    }
    assert_eq!(
        wire_types::<Fixture>(),
        ["plain_unit", "custom_tuple", "named_fields"]
    );
}

/// Список типов фич и заявленное число из `docs/MCP.md`.
fn mcp_feature_types() -> (Vec<String>, usize) {
    let anchor = MCP_DOC
        .find("Фичи (`type` в `add_feature`)")
        .expect("в MCP.md нет списка типов фич");
    let rest = &MCP_DOC[anchor..];
    let after_colon = rest.find("):").map(|i| &rest[i + 2..]).unwrap_or(rest);
    let mut block = String::new();
    let mut declared = None;
    for line in after_colon.lines() {
        block.push_str(line);
        block.push('\n');
        if let Some(pos) = line.find(" типов)") {
            let digits: String = line[..pos]
                .chars()
                .rev()
                .take_while(|ch| ch.is_ascii_digit())
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            declared = digits.parse().ok();
            break;
        }
    }
    let names = block
        .split('`')
        .skip(1)
        .step_by(2)
        .map(str::to_string)
        .collect();
    (names, declared.expect("в списке типов нет числа «N типов»"))
}

/// Имена подкоманд из `enum Command` в `src/cli.rs` в `kebab-case`.
fn cli_commands() -> Vec<String> {
    let start = CLI_RS
        .find("pub enum Command {")
        .expect("в cli.rs нет enum Command");
    let mut names = Vec::new();
    for line in CLI_RS[start..].lines().skip(1) {
        if line == "}" {
            break;
        }
        let trimmed = line.trim();
        if trimmed.starts_with("///") || trimmed.starts_with("//") {
            continue;
        }
        let Some(name) = trimmed.split('(').next() else {
            continue;
        };
        if name
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_uppercase())
        {
            names.push(kebab_case(name));
        }
    }
    names
}

fn kebab_case(name: &str) -> String {
    let mut out = String::new();
    for (index, ch) in name.chars().enumerate() {
        if ch.is_uppercase() {
            if index > 0 {
                out.push('-');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

#[test]
fn mcp_tools_table_matches_tool_names() {
    let expected = tool_names_from_source();
    let documented = mcp_tool_table();
    assert_eq!(expected.len(), 24, "TOOL_NAMES: {expected:?}");
    assert_eq!(
        documented.len(),
        expected.len(),
        "в таблице MCP.md {} строк, а TOOL_NAMES — {}: {documented:?}",
        documented.len(),
        expected.len()
    );
    let unique: BTreeSet<&String> = documented.iter().collect();
    assert_eq!(
        unique.len(),
        documented.len(),
        "дубли в таблице: {documented:?}"
    );
    for name in &expected {
        assert!(
            documented.contains(name),
            "инструмент {name} не описан в таблице MCP.md: {documented:?}"
        );
    }
    let heading = format!("## Инструменты ({})", expected.len());
    assert!(MCP_DOC.contains(&heading), "нет заголовка «{heading}»");
}

#[test]
fn mcp_feature_types_match_feature_kind() {
    let expected = wire_types::<qubite_cad::part::FeatureKind>();
    let (documented, declared) = mcp_feature_types();
    assert_eq!(expected.len(), 28, "FeatureKind: {expected:?}");
    assert_eq!(
        documented.len(),
        expected.len(),
        "в списке MCP.md {} типов, в FeatureKind — {}",
        documented.len(),
        expected.len()
    );
    assert_eq!(declared, expected.len(), "заявлено «{declared} типов»");
    let expected_set: BTreeSet<_> = expected.iter().copied().collect();
    let documented_set: BTreeSet<_> = documented.iter().map(String::as_str).collect();
    assert_eq!(expected_set, documented_set);
}

#[test]
fn usage_lists_all_cli_commands() {
    let commands = cli_commands();
    assert_eq!(commands.len(), 29, "enum Command: {commands:?}");
    for command in &commands {
        let needle = format!("`qc {command}");
        assert!(
            USAGE_DOC.contains(&needle),
            "команда {command} не описана в docs/USAGE.md"
        );
    }
    assert!(
        README_DOC.contains("24 инструмент"),
        "README должен упоминать 24 MCP-инструмента"
    );
}

#[test]
fn markdown_code_fences_are_balanced() {
    for (name, doc) in [
        ("README.md", README_DOC),
        ("docs/USAGE.md", USAGE_DOC),
        ("docs/MCP.md", MCP_DOC),
    ] {
        let mut inside = false;
        for (index, line) in doc.lines().enumerate() {
            if line.trim_start().starts_with("```") {
                inside = !inside;
                assert!(
                    inside || line.trim() == "```",
                    "{name}:{}: закрывающий блок должен быть ```",
                    index + 1
                );
            }
        }
        assert!(!inside, "{name}: незакрытый блок ```");
    }
}
