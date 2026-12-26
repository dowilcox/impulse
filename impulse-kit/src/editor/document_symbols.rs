//! The symbols in a file, from LSP `textDocument/documentSymbol` (the
//! Swift `DocumentSymbols`): either the hierarchical `DocumentSymbol[]` or
//! the flat `SymbolInformation[]`, flattened in document order with their
//! nesting, for the palette's @ mode and the outline. Also
//! `workspace/symbol` results, each with its file.
//!
//! Positions are 1-based. Anything malformed is skipped rather than failing
//! the whole list.

use serde_json::Value;
use url::Url;

use crate::uri::uri_to_file_path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineSymbol {
    pub name: String,
    pub detail: Option<String>,
    /// LSP SymbolKind (1 File ... 26 TypeParameter).
    pub kind: i64,
    /// 1-based position of the name (`selectionRange` start, fallback `range` start).
    pub line: usize,
    pub column: usize,
    /// 1-based start of the full enclosing `range`, when present.
    pub range_start_line: Option<usize>,
    pub range_start_column: Option<usize>,
    /// 1-based end of the full enclosing `range`, when present.
    pub end_line: Option<usize>,
    pub end_column: Option<usize>,
    /// 0 for top level.
    pub depth: usize,
    /// Enclosing symbol names, outermost first.
    pub container: Vec<String>,
}

impl OutlineSymbol {
    pub fn kind_name(&self) -> &'static str {
        kind_name(self.kind)
    }
}

/// A `documentSymbol` result (JSON) as a flat list in document order.
pub fn parse(json: &[u8]) -> Vec<OutlineSymbol> {
    let Ok(Value::Array(array)) = serde_json::from_slice::<Value>(json) else {
        return Vec::new();
    };
    parse_value(&array)
}

/// `parse` for an already decoded result.
pub fn parse_value(array: &[Value]) -> Vec<OutlineSymbol> {
    let mut out = Vec::new();
    if array
        .first()
        .is_some_and(|first| first.get("location").is_some())
    {
        // SymbolInformation: flat, with an optional container name.
        for item in array {
            let (Some(name), Some(kind)) = (name_of(item), kind_of(item)) else {
                continue;
            };
            let range = item.get("location").and_then(|l| l.get("range"));
            let Some((line, column)) = start(range) else {
                continue;
            };
            let end_pos = end(range);
            let container: Vec<String> = item
                .get("containerName")
                .and_then(Value::as_str)
                .filter(|c| !c.is_empty())
                .map(|c| vec![c.to_string()])
                .unwrap_or_default();
            out.push(OutlineSymbol {
                name,
                detail: None,
                kind,
                line,
                column,
                range_start_line: Some(line),
                range_start_column: Some(column),
                end_line: end_pos.map(|(l, _)| l),
                end_column: end_pos.map(|(_, c)| c),
                depth: container.len(),
                container,
            });
        }
        out.sort_by_key(|s| (s.line, s.column));
        return out;
    }
    walk(array, &[], &mut out);
    out
}

fn walk(items: &[Value], container: &[String], out: &mut Vec<OutlineSymbol>) {
    let mut ordered: Vec<&Value> = items.iter().collect();
    ordered.sort_by_key(|item| start(item.get("range")).unwrap_or((0, 0)));
    for item in ordered {
        let (Some(name), Some(kind)) = (name_of(item), kind_of(item)) else {
            continue;
        };
        let full_range = item.get("range");
        let range_start = start(full_range);
        let range_end = end(full_range);
        let Some((line, column)) = start(item.get("selectionRange")).or(range_start) else {
            continue;
        };
        let detail = item
            .get("detail")
            .and_then(Value::as_str)
            .filter(|d| !d.is_empty())
            .map(String::from);
        out.push(OutlineSymbol {
            name: name.clone(),
            detail,
            kind,
            line,
            column,
            range_start_line: range_start.map(|(l, _)| l),
            range_start_column: range_start.map(|(_, c)| c),
            end_line: range_end.map(|(l, _)| l),
            end_column: range_end.map(|(_, c)| c),
            depth: container.len(),
            container: container.to_vec(),
        });
        if let Some(children) = item.get("children").and_then(Value::as_array) {
            if !children.is_empty() {
                let mut inner = container.to_vec();
                inner.push(name);
                walk(children, &inner, out);
            }
        }
    }
}

/// `workspace/symbol` results (SymbolInformation or WorkspaceSymbol): each
/// symbol with the path of the file it's in. Symbols outside `file:` URIs
/// are left out.
pub fn parse_workspace(json: &[u8]) -> Vec<(OutlineSymbol, String)> {
    let Ok(Value::Array(array)) = serde_json::from_slice::<Value>(json) else {
        return Vec::new();
    };
    array
        .iter()
        .filter_map(|item| {
            let name = name_of(item)?;
            let kind = kind_of(item)?;
            let location = item.get("location")?;
            let uri = location.get("uri")?.as_str()?;
            if Url::parse(uri).ok()?.scheme() != "file" {
                return None;
            }
            // WorkspaceSymbol may leave the range out until resolved: line 1.
            let range = location.get("range");
            let range_start = start(range);
            let range_end = end(range);
            let (line, column) = range_start.unwrap_or((1, 1));
            let container = item
                .get("containerName")
                .and_then(Value::as_str)
                .filter(|c| !c.is_empty())
                .map(|c| vec![c.to_string()])
                .unwrap_or_default();
            let symbol = OutlineSymbol {
                name,
                detail: None,
                kind,
                line,
                column,
                range_start_line: range_start.map(|(l, _)| l),
                range_start_column: range_start.map(|(_, c)| c),
                end_line: range_end.map(|(l, _)| l),
                end_column: range_end.map(|(_, c)| c),
                depth: 0,
                container,
            };
            Some((symbol, uri_to_file_path(uri)))
        })
        .collect()
}

fn name_of(item: &Value) -> Option<String> {
    item.get("name")?.as_str().map(String::from)
}

fn kind_of(item: &Value) -> Option<i64> {
    let kind = item.get("kind")?;
    kind.as_i64().or_else(|| kind.as_f64().map(|f| f as i64))
}

fn number(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    value.as_i64().or_else(|| value.as_f64().map(|f| f as i64))
}

/// A range's start as 1-based (line, column).
fn start(range: Option<&Value>) -> Option<(usize, usize)> {
    let start = range?.get("start")?;
    let line = number(start.get("line"))?;
    let character = number(start.get("character"))?;
    Some(((line + 1).max(0) as usize, (character + 1).max(0) as usize))
}

/// A range's end as 1-based (line, column).
fn end(range: Option<&Value>) -> Option<(usize, usize)> {
    let end = range?.get("end")?;
    let line = number(end.get("line"))?;
    let character = number(end.get("character"))?;
    Some(((line + 1).max(0) as usize, (character + 1).max(0) as usize))
}

fn range_start(symbol: &OutlineSymbol) -> (usize, usize) {
    (
        symbol.range_start_line.unwrap_or(symbol.line),
        symbol.range_start_column.unwrap_or(symbol.column),
    )
}

/// Outermost-to-innermost enclosing symbol chain at the 1-based cursor
/// `(line, column)`. Uses full symbol ranges when `end_line` is present, and
/// falls back to the nearest preceding symbol and its container chain for flat
/// `SymbolInformation` entries that lack end ranges.
pub fn enclosing_chain(
    symbols: &[OutlineSymbol],
    line: usize,
    column: usize,
) -> Vec<&OutlineSymbol> {
    let cursor = (line, column);
    let mut chain: Vec<&OutlineSymbol> = Vec::new();
    for symbol in symbols {
        let Some(end_line) = symbol.end_line else {
            continue;
        };
        let start = range_start(symbol);
        let end = (end_line, symbol.end_column.unwrap_or(usize::MAX));
        if cursor >= start && cursor <= end {
            while chain.last().is_some_and(|top| top.depth >= symbol.depth) {
                chain.pop();
            }
            chain.push(symbol);
        }
    }
    if !chain.is_empty() {
        return chain;
    }

    // Fallback for flat symbols without end ranges: pick the nearest preceding
    // symbol lacking `end_line`, then reconstruct its enclosing ancestors.
    let Some(idx) = symbols
        .iter()
        .enumerate()
        .rev()
        .find(|(_, s)| s.end_line.is_none() && range_start(s) <= cursor)
        .map(|(i, _)| i)
    else {
        return Vec::new();
    };

    let leaf = &symbols[idx];
    let mut reversed = vec![leaf];
    if !leaf.container.is_empty() {
        let mut expected_depth = leaf.depth;
        for name in leaf.container.iter().rev() {
            expected_depth = expected_depth.saturating_sub(1);
            if let Some(parent) = symbols[..idx]
                .iter()
                .rev()
                .find(|s| s.name == *name && s.depth == expected_depth)
                .or_else(|| symbols[..idx].iter().rev().find(|s| s.name == *name))
            {
                reversed.push(parent);
            }
        }
    } else {
        let mut wanted_depth = leaf.depth;
        for s in symbols[..idx].iter().rev() {
            if wanted_depth == 0 {
                break;
            }
            if s.depth < wanted_depth {
                reversed.push(s);
                wanted_depth = s.depth;
            }
        }
    }
    reversed.reverse();
    reversed
}

/// Sibling symbols at the same nesting depth and container as `symbol`.
pub fn siblings_at<'a>(
    symbols: &'a [OutlineSymbol],
    symbol: &OutlineSymbol,
) -> Vec<&'a OutlineSymbol> {
    symbols
        .iter()
        .filter(|s| s.depth == symbol.depth && s.container == symbol.container)
        .collect()
}

pub fn kind_name(kind: i64) -> &'static str {
    const NAMES: [&str; 26] = [
        "file",
        "module",
        "namespace",
        "package",
        "class",
        "method",
        "property",
        "field",
        "constructor",
        "enum",
        "interface",
        "function",
        "variable",
        "constant",
        "string",
        "number",
        "boolean",
        "array",
        "object",
        "key",
        "null",
        "enum member",
        "struct",
        "event",
        "operator",
        "type parameter",
    ];
    usize::try_from(kind)
        .ok()
        .and_then(|k| k.checked_sub(1))
        .and_then(|i| NAMES.get(i))
        .copied()
        .unwrap_or("symbol")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hierarchical_symbols_flatten_in_document_order() {
        let json = r#"
        [{"name": "Search", "kind": 23, "detail": "",
          "range": {"start": {"line": 0, "character": 0}, "end": {"line": 9, "character": 1}},
          "selectionRange": {"start": {"line": 0, "character": 7}, "end": {"line": 0, "character": 13}},
          "children": [
            {"name": "run", "kind": 6, "detail": "(String) -> [String]",
             "range": {"start": {"line": 5, "character": 2}, "end": {"line": 8, "character": 3}},
             "selectionRange": {"start": {"line": 5, "character": 7}, "end": {"line": 5, "character": 10}}},
            {"name": "index", "kind": 7,
             "range": {"start": {"line": 1, "character": 2}, "end": {"line": 1, "character": 20}},
             "selectionRange": {"start": {"line": 1, "character": 6}, "end": {"line": 1, "character": 11}}}]},
         {"name": "main", "kind": 12,
          "range": {"start": {"line": 11, "character": 0}, "end": {"line": 12, "character": 1}},
          "selectionRange": {"start": {"line": 11, "character": 5}, "end": {"line": 11, "character": 9}}}]
        "#;
        let symbols = parse(json.as_bytes());
        let names: Vec<&str> = symbols.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["Search", "index", "run", "main"]);
        let depths: Vec<usize> = symbols.iter().map(|s| s.depth).collect();
        assert_eq!(depths, vec![0, 1, 1, 0]);
        assert_eq!(symbols[2].container, vec!["Search"]);
        // 1-based, from the selection range.
        assert_eq!((symbols[2].line, symbols[2].column), (6, 8));
        assert_eq!(symbols[2].detail.as_deref(), Some("(String) -> [String]"));
        assert_eq!(symbols[0].detail, None, "empty details are dropped");
        assert_eq!(symbols[0].kind_name(), "struct");
        assert_eq!(symbols[3].kind_name(), "function");
    }

    #[test]
    fn flat_symbol_information_uses_container_names() {
        let json = r#"
        [{"name": "helper", "kind": 12, "containerName": "Utils",
          "location": {"uri": "file:///a.py", "range": {"start": {"line": 4, "character": 4}, "end": {"line": 6, "character": 0}}}},
         {"name": "Utils", "kind": 5,
          "location": {"uri": "file:///a.py", "range": {"start": {"line": 2, "character": 0}, "end": {"line": 9, "character": 0}}}}]
        "#;
        let symbols = parse(json.as_bytes());
        let names: Vec<&str> = symbols.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["Utils", "helper"]);
        assert_eq!(symbols[1].container, vec!["Utils"]);
        assert_eq!(symbols[1].depth, 1);
        assert!(parse(b"null").is_empty());
        assert_eq!(kind_name(99), "symbol");
        assert_eq!(kind_name(0), "symbol");
    }

    #[test]
    fn workspace_symbols_carry_their_files() {
        let json = r#"
        [{"name": "Search", "kind": 5, "containerName": "app",
          "location": {"uri": "file:///repo/src/search.ts", "range": {"start": {"line": 3, "character": 13}, "end": {"line": 3, "character": 19}}}},
         {"name": "lazy", "kind": 12, "location": {"uri": "file:///repo/a%20b.ts"}},
         {"name": "remote", "kind": 12, "location": {"uri": "https://example.com/x.ts"}}]
        "#;
        let results = parse_workspace(json.as_bytes());
        let paths: Vec<&str> = results.iter().map(|(_, p)| p.as_str()).collect();
        assert_eq!(paths, vec!["/repo/src/search.ts", "/repo/a b.ts"]);
        assert_eq!((results[0].0.line, results[0].0.column), (4, 14));
        assert_eq!(results[0].0.container, vec!["app"]);
        assert_eq!(results[1].0.line, 1, "no range yet");
    }

    #[test]
    fn enclosing_chain_tracks_nested_document_symbols() {
        let json = r#"
        [{"name": "TTLCache", "kind": 5,
          "range": {"start": {"line": 0, "character": 0}, "end": {"line": 14, "character": 1}},
          "selectionRange": {"start": {"line": 0, "character": 6}, "end": {"line": 0, "character": 14}},
          "children": [
            {"name": "get", "kind": 6,
             "range": {"start": {"line": 2, "character": 2}, "end": {"line": 7, "character": 3}},
             "selectionRange": {"start": {"line": 2, "character": 6}, "end": {"line": 2, "character": 9}},
             "children": [
               {"name": "entry", "kind": 13,
                "range": {"start": {"line": 4, "character": 4}, "end": {"line": 5, "character": 20}},
                "selectionRange": {"start": {"line": 4, "character": 10}, "end": {"line": 4, "character": 15}}}
             ]},
            {"name": "set", "kind": 6,
             "range": {"start": {"line": 9, "character": 2}, "end": {"line": 12, "character": 3}},
             "selectionRange": {"start": {"line": 9, "character": 6}, "end": {"line": 9, "character": 9}}}
          ]},
         {"name": "helper", "kind": 12,
          "range": {"start": {"line": 17, "character": 0}, "end": {"line": 19, "character": 1}},
          "selectionRange": {"start": {"line": 17, "character": 9}, "end": {"line": 17, "character": 15}}}]
        "#;
        let symbols = parse(json.as_bytes());
        assert_eq!(symbols[0].end_line, Some(15));
        assert_eq!(symbols[0].end_column, Some(2));
        // On the `class` keyword before selectionRange start.
        let names = |line, col| -> Vec<&str> {
            enclosing_chain(&symbols, line, col)
                .into_iter()
                .map(|s| s.name.as_str())
                .collect()
        };
        assert_eq!(names(1, 2), vec!["TTLCache"]);
        assert_eq!(names(3, 4), vec!["TTLCache", "get"]);
        assert_eq!(names(5, 8), vec!["TTLCache", "get", "entry"]);
        assert_eq!(names(9, 1), vec!["TTLCache"]);
        assert_eq!(names(11, 5), vec!["TTLCache", "set"]);
        // Blank line between top-level symbols has no enclosing chain.
        assert!(names(16, 1).is_empty());
        assert_eq!(names(18, 5), vec!["helper"]);

        let method_siblings: Vec<&str> = siblings_at(&symbols, &symbols[1])
            .into_iter()
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(method_siblings, vec!["get", "set"]);
        let top_siblings: Vec<&str> = siblings_at(&symbols, &symbols[0])
            .into_iter()
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(top_siblings, vec!["TTLCache", "helper"]);
    }

    #[test]
    fn enclosing_chain_falls_back_for_flat_symbols_without_end_ranges() {
        let sym = |name: &str, line: usize, depth: usize, container: &[&str]| OutlineSymbol {
            name: name.into(),
            detail: None,
            kind: 12,
            line,
            column: 1,
            range_start_line: None,
            range_start_column: None,
            end_line: None,
            end_column: None,
            depth,
            container: container.iter().map(|s| (*s).to_string()).collect(),
        };
        let symbols = vec![
            sym("Utils", 3, 0, &[]),
            sym("parse", 5, 1, &["Utils"]),
            sym("format", 10, 1, &["Utils"]),
            sym("main", 18, 0, &[]),
        ];
        let names = |line, col| -> Vec<&str> {
            enclosing_chain(&symbols, line, col)
                .into_iter()
                .map(|s| s.name.as_str())
                .collect()
        };
        assert!(names(1, 1).is_empty());
        assert_eq!(names(3, 1), vec!["Utils"]);
        assert_eq!(names(7, 1), vec!["Utils", "parse"]);
        assert_eq!(names(12, 1), vec!["Utils", "format"]);
        assert_eq!(names(20, 1), vec!["main"]);
    }

    #[test]
    fn flat_symbol_information_ignores_empty_container_name() {
        let json = r#"
        [{"name": "TTLCache", "kind": 5, "containerName": "",
          "location": {"uri": "file:///cache.cpp", "range": {"start": {"line": 2, "character": 0}, "end": {"line": 22, "character": 1}}}},
         {"name": "get", "kind": 6, "containerName": "TTLCache",
          "location": {"uri": "file:///cache.cpp", "range": {"start": {"line": 4, "character": 4}, "end": {"line": 12, "character": 5}}}}]
        "#;
        let symbols = parse(json.as_bytes());
        assert_eq!(symbols[0].depth, 0);
        assert!(symbols[0].container.is_empty());
        assert_eq!(symbols[1].depth, 1);
        let chain: Vec<&str> = enclosing_chain(&symbols, 8, 10)
            .into_iter()
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(chain, vec!["TTLCache", "get"]);
    }
}
