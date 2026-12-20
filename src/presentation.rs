use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

const MAX_DEPTH: usize = 4;
const MAX_NODES: usize = 64;
const MAX_ENTRIES: usize = 128;
const MAX_STRING_BYTES: usize = 64 * 1024;
const MAX_VIEW_BYTES: usize = 64 * 1024;
const MAX_SHORT_CHARS: usize = 80;

fn default_position() -> String {
    "end".to_owned()
}

fn default_placeholder() -> String {
    "跟 Relay 说…".to_owned()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct View {
    #[serde(default = "default_position")]
    pub position: String,
    #[serde(default = "default_placeholder")]
    pub placeholder: String,
    pub nodes: Vec<Node>,
}

impl Default for View {
    fn default() -> Self {
        Self {
            position: default_position(),
            placeholder: default_placeholder(),
            nodes: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Node {
    Text {
        text: String,
    },
    Columns {
        children: Vec<Node>,
        #[serde(default)]
        weights: Vec<u32>,
    },
    Section {
        title: String,
        #[serde(default)]
        dense: bool,
        #[serde(default)]
        entries: Vec<Item>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub id: String,
    #[serde(default)]
    pub workspace: String,
    pub title: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub proposal: bool,
    #[serde(default)]
    pub suggestion: String,
    #[serde(default)]
    pub links: Vec<Link>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Link {
    pub id: String,
    pub label: String,
}

pub(crate) fn parse_presentation_details(details: &Value) -> Result<View, String> {
    let object = details
        .as_object()
        .ok_or_else(|| "呈现结果 details 必须是对象".to_owned())?;
    if object.len() != 1 || !object.contains_key("view") {
        return Err("呈现结果 details 必须且只能包含 view".to_owned());
    }
    let value = object
        .get("view")
        .ok_or_else(|| "呈现结果缺少 view".to_owned())?;
    parse_view(value)
}

pub(crate) fn parse_view(value: &Value) -> Result<View, String> {
    let mut view: View = serde_json::from_value(value.clone())
        .map_err(|error| format!("无效的呈现视图：{error}"))?;
    validate_view(&mut view)?;
    Ok(view)
}

fn validate_view(view: &mut View) -> Result<(), String> {
    if !matches!(view.position.as_str(), "start" | "end") {
        return Err("position 只能是 start 或 end".to_owned());
    }
    validate_text(&view.placeholder, "placeholder")?;

    let mut budget = Budget::default();
    for node in &mut view.nodes {
        validate_node(node, 1, &mut budget)?;
    }

    let size = serde_json::to_vec(view)
        .map_err(|error| format!("无法计算呈现视图大小：{error}"))?
        .len();
    if size > MAX_VIEW_BYTES {
        return Err(format!("呈现视图总大小超过 {} 字节上限", MAX_VIEW_BYTES));
    }
    Ok(())
}

#[derive(Default)]
struct Budget {
    nodes: usize,
    entries: usize,
    item_ids: HashSet<String>,
}

fn validate_node(node: &mut Node, depth: usize, budget: &mut Budget) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err(format!("nodes 递归深度超过 {MAX_DEPTH} 层上限"));
    }
    budget.nodes = budget
        .nodes
        .checked_add(1)
        .ok_or_else(|| "节点数量溢出".to_owned())?;
    if budget.nodes > MAX_NODES {
        return Err(format!("节点总数超过 {MAX_NODES} 上限"));
    }

    match node {
        Node::Text { text } => {
            validate_required_text(text, "text")?;
        }
        Node::Columns { children, weights } => {
            if !(2..=3).contains(&children.len()) {
                return Err("columns 必须包含 2 到 3 个子节点".to_owned());
            }
            if weights.is_empty() {
                *weights = if children.len() == 2 {
                    vec![58, 42]
                } else {
                    vec![1; children.len()]
                };
            } else {
                if weights.len() != children.len() {
                    return Err("weights 必须为空或与 children 等长".to_owned());
                }
                if weights.iter().any(|weight| !(1..=100).contains(weight)) {
                    return Err("weights 的每个值必须在 1 到 100 之间".to_owned());
                }
            }
            for child in children {
                validate_node(child, depth + 1, budget)?;
            }
        }
        Node::Section {
            title,
            dense: _,
            entries,
        } => {
            validate_required_text(title, "title")?;
            budget.entries = budget
                .entries
                .checked_add(entries.len())
                .ok_or_else(|| "条目数量溢出".to_owned())?;
            if budget.entries > MAX_ENTRIES {
                return Err(format!("条目总数超过 {MAX_ENTRIES} 上限"));
            }
            for entry in entries {
                validate_item(entry, budget)?;
            }
        }
    }
    Ok(())
}

fn validate_item(item: &Item, budget: &mut Budget) -> Result<(), String> {
    validate_short_identifier(&item.id, "id", true)?;
    if item.id.starts_with("host:") {
        return Err("条目 id 禁止使用 host: 前缀".to_owned());
    }
    if !budget.item_ids.insert(item.id.clone()) {
        return Err(format!("条目 id 在视图中重复：{}", item.id));
    }
    validate_short_identifier(&item.workspace, "workspace", false)?;
    validate_required_text(&item.title, "title")?;
    validate_text(&item.text, "text")?;
    validate_text(&item.suggestion, "suggestion")?;

    if item.proposal && (item.active || !item.suggestion.is_empty() || !item.links.is_empty()) {
        return Err("proposal 条目不能同时 active、带 suggestion 或 links".to_owned());
    }

    let mut link_ids = HashSet::new();
    for link in &item.links {
        validate_short_identifier(&link.id, "link id", true)?;
        if !link_ids.insert(link.id.as_str()) {
            return Err(format!("同一条目下 link id 重复：{}", link.id));
        }
        validate_short_identifier(&link.label, "label", true)?;
    }
    Ok(())
}

fn validate_required_text(text: &str, field: &str) -> Result<(), String> {
    validate_text(text, field)?;
    if text.trim().is_empty() {
        return Err(format!("{field} 不能为空"));
    }
    Ok(())
}

fn validate_text(text: &str, field: &str) -> Result<(), String> {
    if text.len() > MAX_STRING_BYTES {
        return Err(format!("{field} 超过 {} 字节上限", MAX_STRING_BYTES));
    }
    if text.contains('\0') {
        return Err(format!("{field} 不能包含 NUL"));
    }
    Ok(())
}

fn validate_short_identifier(text: &str, field: &str, required: bool) -> Result<(), String> {
    validate_text(text, field)?;
    if required && text.trim().is_empty() {
        return Err(format!("{field} 不能为空"));
    }
    if text.chars().count() > MAX_SHORT_CHARS {
        return Err(format!("{field} 超过 {MAX_SHORT_CHARS} 字符上限"));
    }
    if text
        .chars()
        .any(|character| matches!(character, '\r' | '\n' | '\u{2028}' | '\u{2029}'))
    {
        return Err(format!("{field} 必须是单行字符串"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(id: &str) -> Value {
        json!({
            "id": id,
            "workspace": "relay",
            "title": "任务",
            "text": "说明"
        })
    }

    #[test]
    fn valid_three_kind_layout_applies_defaults_and_weights() {
        let view = parse_view(&json!({
            "nodes": [
                {"kind": "text", "text": "概览"},
                {
                    "kind": "columns",
                    "children": [
                        {"kind": "section", "title": "进行中", "entries": [item("a")]},
                        {"kind": "section", "title": "建议", "entries": [item("b")]}
                    ]
                },
                {
                    "kind": "columns",
                    "weights": [1, 100, 50],
                    "children": [
                        {"kind": "text", "text": "一"},
                        {"kind": "text", "text": "二"},
                        {"kind": "text", "text": "三"}
                    ]
                },
                {
                    "kind": "columns",
                    "children": [
                        {"kind": "text", "text": "左"},
                        {"kind": "text", "text": "中"},
                        {"kind": "text", "text": "右"}
                    ]
                }
            ]
        }))
        .expect("valid view");

        assert_eq!(view.position, "end");
        assert_eq!(view.placeholder, "跟 Relay 说…");
        match &view.nodes[1] {
            Node::Columns { weights, .. } => assert_eq!(weights, &vec![58, 42]),
            _ => panic!("expected columns"),
        }
        match &view.nodes[2] {
            Node::Columns { weights, .. } => assert_eq!(weights, &vec![1, 100, 50]),
            _ => panic!("expected explicit weights"),
        }
        match &view.nodes[3] {
            Node::Columns { weights, .. } => assert_eq!(weights, &vec![1, 1, 1]),
            _ => panic!("expected equal weights"),
        }
        match &view.nodes[1] {
            Node::Columns { children, .. } => match &children[0] {
                Node::Section { dense, .. } => assert!(!dense),
                _ => panic!("expected nested section"),
            },
            _ => panic!("expected columns"),
        }
    }

    #[test]
    fn optional_item_fields_default_and_valid_items_are_normalized() {
        let view = parse_view(&json!({
            "position": "start",
            "placeholder": "输入",
            "nodes": [{
                "kind": "section",
                "title": "工作",
                "dense": true,
                "entries": [{
                    "id": "task-1",
                    "workspace": "",
                    "title": "复核",
                    "suggestion": "可先验证",
                    "links": [{"id": "l1", "label": "会话分工"}]
                }]
            }, {
                "kind": "section",
                "title": "空分区"
            }]
        }))
        .expect("valid defaults");

        let Node::Section { entries, dense, .. } = &view.nodes[0] else {
            panic!("expected section");
        };
        assert!(dense);
        assert!(!entries[0].active);
        assert!(!entries[0].proposal);
        assert_eq!(entries[0].text, "");
        assert_eq!(entries[0].suggestion, "可先验证");
        assert_eq!(entries[0].links[0].id, "l1");
        match &view.nodes[1] {
            Node::Section { entries, .. } => assert!(entries.is_empty()),
            _ => panic!("expected empty section"),
        }
    }

    #[test]
    fn details_require_exactly_one_view_field() {
        let valid = json!({"view": {"nodes": []}});
        assert!(parse_presentation_details(&valid).is_ok());
        assert!(parse_presentation_details(&json!({"view": {"nodes": []}, "extra": 1})).is_err());
        assert!(parse_presentation_details(&json!({"nodes": []})).is_err());
    }

    #[test]
    fn rejects_unknown_fields_kinds_and_bad_positions() {
        assert!(parse_view(&json!({"nodes": [], "extra": true})).is_err());
        assert!(parse_view(&json!({"position": "middle", "nodes": []})).is_err());
        assert!(parse_view(&json!({"nodes": [{"kind": "unknown"}]})).is_err());
        assert!(
            parse_view(&json!({"nodes": [{"kind": "text", "text": "a", "extra": 1}]})).is_err()
        );
        assert!(parse_view(&json!({
            "nodes": [{"kind": "section", "title": "x", "entries": [{"id": "a", "title": "b", "text": "", "extra": 1}]}]
        }))
        .is_err());
    }

    #[test]
    fn rejects_invalid_columns_weights_and_depth() {
        assert!(parse_view(&json!({"nodes": [{"kind": "columns", "children": []}]})).is_err());
        assert!(
            parse_view(&json!({
                "nodes": [{"kind": "columns", "children": [
                    {"kind": "text", "text": "a"},
                    {"kind": "text", "text": "b"}
                ], "weights": [1]}]
            }))
            .is_err()
        );
        assert!(
            parse_view(&json!({
                "nodes": [{"kind": "columns", "children": [
                    {"kind": "text", "text": "a"},
                    {"kind": "text", "text": "b"}
                ], "weights": [0, 101]}]
            }))
            .is_err()
        );

        let mut node = json!({"kind": "text", "text": "底"});
        for _ in 0..4 {
            node = json!({
                "kind": "columns",
                "children": [node, {"kind": "text", "text": "叶"}]
            });
        }
        assert!(parse_view(&json!({"nodes": [node]})).is_err());

        let mut valid = json!({"kind": "text", "text": "底"});
        for _ in 0..3 {
            valid = json!({
                "kind": "columns",
                "children": [valid, {"kind": "text", "text": "叶"}]
            });
        }
        assert!(parse_view(&json!({"nodes": [valid]})).is_ok());
    }

    #[test]
    fn rejects_invalid_ids_proposals_text_and_limits() {
        assert!(parse_view(&json!({"nodes": [{"kind": "text", "text": "a\0b"}]})).is_err());
        assert!(parse_view(&json!({"nodes": [{"kind": "text", "text": ""}]})).is_err());
        assert!(
            parse_view(&json!({
                "nodes": [{"kind": "section", "title": "x", "entries": [item("host:1")]}]
            }))
            .is_err()
        );
        assert!(parse_view(&json!({
            "nodes": [{"kind": "section", "title": "x", "entries": [item("same"), item("same")]}]
        }))
        .is_err());
        assert!(
            parse_view(&json!({
                "nodes": [{"kind": "section", "title": "x", "entries": [
                    {"id": "task", "title": "t", "text": ""}]
                }]
            }))
            .is_ok()
        );
        assert!(
            parse_view(&json!({
                "nodes": [{"kind": "section", "title": "x", "entries": [
                    {"id": "task", "workspace": "a\nb", "title": "t", "text": ""}]
                }]
            }))
            .is_err()
        );
        assert!(
            parse_view(&json!({
                "nodes": [{"kind": "section", "title": "x", "entries": [{
                    "id": "task", "title": "t", "text": "说明", "proposal": true, "active": true
                }]}]
            }))
            .is_err()
        );
        assert!(
            parse_view(&json!({
                "nodes": [{"kind": "section", "title": "x", "entries": [{
                    "id": "task", "title": "t", "text": "说明", "proposal": true,
                    "links": [{"id": "l", "label": "分工"}]
                }]}]
            }))
            .is_err()
        );
        assert!(
            parse_view(&json!({
                "nodes": [{"kind": "section", "title": "x", "entries": [{
                    "id": "task", "title": "t", "text": "",
                    "links": [{"id": "l", "label": "一"}, {"id": "l", "label": "二"}]
                }]}]
            }))
            .is_err()
        );
    }

    #[test]
    fn enforces_node_entry_string_and_view_size_limits() {
        let many_nodes: Vec<Value> = (0..65)
            .map(|index| json!({"kind": "text", "text": format!("n{index}")}))
            .collect();
        assert!(parse_view(&json!({"nodes": many_nodes})).is_err());

        let entries: Vec<Value> = (0..129).map(|index| item(&format!("i{index}"))).collect();
        assert!(
            parse_view(&json!({
                "nodes": [{"kind": "section", "title": "x", "entries": entries}]
            }))
            .is_err()
        );

        let long_id = "x".repeat(81);
        assert!(
            parse_view(&json!({
                "nodes": [{"kind": "section", "title": "x", "entries": [item(&long_id)]}]
            }))
            .is_err()
        );

        let long_text = "a".repeat(MAX_STRING_BYTES + 1);
        assert!(
            parse_view(&json!({
                "nodes": [{"kind": "text", "text": long_text}]
            }))
            .is_err()
        );

        let large_view: Vec<Value> = (0..63)
            .map(|index| {
                json!({
                    "kind": "text",
                    "text": format!("{index:04}{}", "a".repeat(1100))
                })
            })
            .collect();
        assert!(parse_view(&json!({"nodes": large_view})).is_err());
    }
}
