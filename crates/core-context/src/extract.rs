//! Tree-sitter extraction: top-level definitions and identifier references per file.

use std::collections::BTreeMap;
use std::path::Path;

use tree_sitter::{Node, Parser};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Rust,
    TypeScript,
    Tsx,
    JavaScript,
    Python,
    Go,
}

impl Lang {
    pub fn from_path(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()? {
            "rs" => Some(Self::Rust),
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            "js" | "jsx" | "mjs" | "cjs" => Some(Self::JavaScript),
            "py" => Some(Self::Python),
            "go" => Some(Self::Go),
            _ => None,
        }
    }

    fn grammar(self) -> tree_sitter::Language {
        match self {
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Self::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::Go => tree_sitter_go::LANGUAGE.into(),
        }
    }
}

/// Test code (tests/ dirs, `*_test.go`, `*.test.ts`, `test_*.py`) is left out of the map: it
/// references everything and is referenced by nothing.
pub fn is_test_path(path: &Path) -> bool {
    let dir_hit = path.components().any(|c| {
        matches!(
            c.as_os_str().to_str(),
            Some("tests" | "__tests__" | "testdata")
        )
    });
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    dir_hit
        || name.ends_with("_test.go")
        || name.starts_with("test_")
        || [".test.", ".spec."].iter().any(|m| name.contains(m))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Definition {
    pub name: String,
    pub kind: &'static str,
    /// 1-based line of the definition.
    pub line: usize,
    /// 1-based last line of the definition (inclusive).
    pub end_line: usize,
    /// First source line of the definition, without a trailing `{`.
    pub signature: String,
    /// Nesting inside containers (impl, trait, class, module): 0 = file level.
    pub depth: usize,
}

#[derive(Debug, Clone, Default)]
pub struct FileSymbols {
    pub defs: Vec<Definition>,
    /// Identifier text (3+ chars) -> occurrences in the file.
    pub refs: BTreeMap<String, u32>,
}

const MAX_AST_DEPTH: usize = 128;
const MIN_REF_LEN: usize = 3;
const MAX_SIGNATURE_CHARS: usize = 120;

/// What a node means for the map: `(label, is_container, is_function)`.
fn def_kind(lang: Lang, kind: &str) -> Option<(&'static str, bool, bool)> {
    match lang {
        Lang::Rust => Some(match kind {
            "function_item" | "function_signature_item" => ("fn", false, true),
            "struct_item" => ("struct", false, false),
            "enum_item" => ("enum", false, false),
            "union_item" => ("union", false, false),
            "trait_item" => ("trait", true, false),
            "impl_item" => ("impl", true, false),
            "type_item" => ("type", false, false),
            "const_item" => ("const", false, false),
            "static_item" => ("static", false, false),
            "mod_item" => ("mod", true, false),
            "macro_definition" => ("macro", false, false),
            _ => return None,
        }),
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => Some(match kind {
            "function_declaration" | "generator_function_declaration" => ("function", false, true),
            "class_declaration" | "abstract_class_declaration" => ("class", true, false),
            "interface_declaration" => ("interface", true, false),
            "type_alias_declaration" => ("type", false, false),
            "enum_declaration" => ("enum", false, false),
            "method_definition" | "method_signature" | "abstract_method_signature" => {
                ("method", false, true)
            }
            _ => return None,
        }),
        Lang::Python => Some(match kind {
            "function_definition" => ("def", false, true),
            "class_definition" => ("class", true, false),
            _ => return None,
        }),
        Lang::Go => Some(match kind {
            "function_declaration" => ("func", false, true),
            "method_declaration" => ("method", false, true),
            "type_spec" | "type_alias" => ("type", false, false),
            _ => return None,
        }),
    }
}

fn is_ref_kind(kind: &str) -> bool {
    matches!(
        kind,
        "identifier"
            | "type_identifier"
            | "field_identifier"
            | "property_identifier"
            | "shorthand_property_identifier"
            | "package_identifier"
    )
}

struct Walk<'a> {
    lang: Lang,
    src: &'a str,
    out: FileSymbols,
}

impl<'a> Walk<'a> {
    fn text(&self, node: Node<'_>) -> &'a str {
        self.src.get(node.byte_range()).unwrap_or("")
    }

    fn visit(&mut self, node: Node<'_>, depth: usize, inside_fn: bool, level: usize) {
        if level > MAX_AST_DEPTH {
            return;
        }
        let kind = node.kind();
        if self.lang == Lang::Rust
            && kind == "mod_item"
            && node
                .child_by_field_name("name")
                .is_some_and(|n| self.text(n) == "tests")
        {
            return;
        }
        if is_ref_kind(kind) {
            let t = self.text(node);
            if t.len() >= MIN_REF_LEN {
                *self.out.refs.entry(t.to_string()).or_insert(0) += 1;
            }
            return;
        }
        let mut child_depth = depth;
        let mut child_in_fn = inside_fn;
        if let Some((label, container, is_fn)) = def_kind(self.lang, kind) {
            if !inside_fn {
                self.record(node, label, depth);
            }
            if container && !inside_fn {
                child_depth += 1;
            }
            child_in_fn |= is_fn;
        } else if !inside_fn && kind == "variable_declarator" {
            // `const f = () => {}` / `const f = function () {}`
            let is_fn_value = node.child_by_field_name("value").is_some_and(|v| {
                matches!(
                    v.kind(),
                    "arrow_function" | "function_expression" | "function"
                )
            });
            if is_fn_value {
                self.record(node, "function", depth);
                child_in_fn = true;
            }
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.visit(child, child_depth, child_in_fn, level + 1);
        }
    }

    fn record(&mut self, node: Node<'_>, kind: &'static str, depth: usize) {
        let name_node = match (self.lang, kind) {
            (Lang::Rust, "impl") => node.child_by_field_name("type"),
            _ => node.child_by_field_name("name"),
        };
        let Some(name_node) = name_node else { return };
        let name = self.text(name_node).trim().to_string();
        if name.is_empty() {
            return;
        }
        let signature = signature_of(self.text(node));
        let (start, end) = (node.start_position(), node.end_position());
        // A node that ends at column 0 (trailing newline) does not cover that last row.
        let end_row = if end.column == 0 && end.row > start.row {
            end.row - 1
        } else {
            end.row
        };
        self.out.defs.push(Definition {
            name,
            kind,
            line: start.row + 1,
            end_line: end_row + 1,
            signature,
            depth,
        });
    }
}

/// The declaration head: up to 4 source lines, ending before the body (`{`) or at a line that
/// ends with `;` or `:`; whitespace collapsed, capped at [`MAX_SIGNATURE_CHARS`].
fn signature_of(text: &str) -> String {
    let mut head = String::new();
    for line in text.lines().take(4) {
        let line = line.trim();
        if !head.is_empty() {
            head.push(' ');
        }
        head.push_str(line);
        if line.contains('{') || line.ends_with(';') || line.ends_with(':') {
            break;
        }
    }
    let head = head.split('{').next().unwrap_or("").trim_end();
    head.chars().take(MAX_SIGNATURE_CHARS).collect()
}

/// Parses `source`. Returns `None` only if the grammar cannot be loaded; syntax errors still
/// yield whatever the parser recovered.
pub fn extract(lang: Lang, source: &str) -> Option<FileSymbols> {
    let mut parser = Parser::new();
    parser.set_language(&lang.grammar()).ok()?;
    let tree = parser.parse(source, None)?;
    let mut walk = Walk {
        lang,
        src: source,
        out: FileSymbols::default(),
    };
    walk.visit(tree.root_node(), 0, false, 0);
    Some(walk.out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defs(lang: Lang, src: &str) -> Vec<(String, &'static str, usize)> {
        extract(lang, src)
            .unwrap()
            .defs
            .into_iter()
            .map(|d| (d.name, d.kind, d.depth))
            .collect()
    }

    #[test]
    fn rust_definitions_methods_and_refs() {
        let src = "pub struct Foo;\nimpl Foo {\n    pub fn bar(&self) -> u32 { helper() }\n}\nfn helper() -> u32 { fn inner() {} 1 }\ntrait T { fn m(&self); }\n";
        let got = defs(Lang::Rust, src);
        assert_eq!(
            got,
            [
                ("Foo".into(), "struct", 0),
                ("Foo".into(), "impl", 0),
                ("bar".into(), "fn", 1),
                ("helper".into(), "fn", 0),
                ("T".into(), "trait", 0),
                ("m".into(), "fn", 1),
            ]
        );
        let sym = extract(Lang::Rust, src).unwrap();
        assert!(sym.refs.get("helper").copied().unwrap_or(0) >= 2);
        assert_eq!(sym.defs[2].signature, "pub fn bar(&self) -> u32");
    }

    #[test]
    fn typescript_and_javascript() {
        let ts = "export class A { run(): void {} }\nexport interface B { x: number }\ntype C = string;\nexport const f = () => 1;\nfunction g() { const local = () => 2; }\n";
        let got = defs(Lang::TypeScript, ts);
        let names: Vec<_> = got.iter().map(|d| (d.0.as_str(), d.1)).collect();
        assert_eq!(
            names,
            [
                ("A", "class"),
                ("run", "method"),
                ("B", "interface"),
                ("C", "type"),
                ("f", "function"),
                ("g", "function")
            ]
        );
        let js = "class K { m() {} }\nfunction h() {}\n";
        assert_eq!(defs(Lang::JavaScript, js).len(), 3);
        assert_eq!(
            defs(Lang::Tsx, "export function App() { return <div/>; }\n").len(),
            1
        );
    }

    #[test]
    fn python_and_go() {
        let py = "@dec\ndef top():\n    def nested():\n        pass\nclass C:\n    def m(self):\n        pass\n";
        assert_eq!(
            defs(Lang::Python, py),
            [
                ("top".into(), "def", 0),
                ("C".into(), "class", 0),
                ("m".into(), "def", 1)
            ]
        );
        let go = "package p\ntype S struct{}\nfunc (s S) M() {}\nfunc F() {}\n";
        let got: Vec<_> = defs(Lang::Go, go).into_iter().map(|d| d.0).collect();
        assert_eq!(got, ["S", "M", "F"]);
    }

    #[test]
    fn broken_source_still_yields_symbols() {
        let got = defs(Lang::Rust, "fn ok() {}\nfn broken( {\n");
        assert!(got.iter().any(|d| d.0 == "ok"));
    }

    #[test]
    fn multi_line_signatures_are_joined_and_tests_modules_skipped() {
        let src = "pub fn long(\n    a: u32,\n    b: u32,\n) -> u32 {\n    a + b\n}\n#[cfg(test)]\nmod tests { fn hidden_case() {} }\n";
        let sym = extract(Lang::Rust, src).unwrap();
        assert_eq!(sym.defs.len(), 1);
        assert_eq!(
            sym.defs[0].signature,
            "pub fn long( a: u32, b: u32, ) -> u32"
        );
        assert!(!sym.refs.contains_key("hidden_case"));
    }

    #[test]
    fn end_line_covers_the_whole_definition_in_every_language() {
        let end = |lang, src: &str, name: &str| {
            let d = extract(lang, src)
                .unwrap()
                .defs
                .into_iter()
                .find(|d| d.name == name)
                .unwrap();
            (d.line, d.end_line)
        };
        assert_eq!(
            end(
                Lang::Rust,
                "fn a() {}
fn b() {
    1;
}
",
                "b"
            ),
            (2, 4)
        );
        assert_eq!(
            end(
                Lang::TypeScript,
                "function f() {}
function g() {
  return 1;
}
",
                "g"
            ),
            (2, 4)
        );
        assert_eq!(
            end(
                Lang::Python,
                "def a():
    pass

def b():
    x = 1
    return x
",
                "b"
            ),
            (4, 6)
        );
        assert_eq!(
            end(
                Lang::Go,
                "package p

func A() {
}

func B() int {
	return 1
}
",
                "B"
            ),
            (6, 8)
        );
        assert_eq!(
            end(
                Lang::Rust,
                "fn one() {}
",
                "one"
            ),
            (1, 1)
        );
    }

    #[test]
    fn test_paths_are_recognised() {
        for p in [
            "crates/x/tests/a.rs",
            "pkg/a_test.go",
            "web/a.test.tsx",
            "py/test_a.py",
        ] {
            assert!(is_test_path(Path::new(p)), "{p}");
        }
        assert!(!is_test_path(Path::new("src/contest.rs")));
    }

    #[test]
    fn language_from_extension() {
        assert_eq!(Lang::from_path(Path::new("a/b.tsx")), Some(Lang::Tsx));
        assert_eq!(Lang::from_path(Path::new("a/b.md")), None);
    }
}
