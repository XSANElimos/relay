use serde::Serialize;
use std::collections::HashMap;

const CONTEXT_PREFIX: &str = "[讨论上下文，仅定位，不代表同意执行]";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Draft {
    pub(crate) text: String,
    pub(crate) selection_start: usize,
    pub(crate) selection_end: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct ContextKey {
    workspace: String,
    id: String,
    label: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Anchor {
    pub(crate) workspace: String,
    pub(crate) id: String,
    pub(crate) label: String,
}

impl Anchor {
    fn key(&self) -> ContextKey {
        ContextKey {
            workspace: self.workspace.clone(),
            id: self.id.clone(),
            label: self.label.clone(),
        }
    }
}

#[derive(Debug)]
pub(crate) struct Composer {
    scope: String,
    quote: Option<Anchor>,
    current: ContextKey,
    drafts: HashMap<ContextKey, Draft>,
}

impl Composer {
    pub(crate) fn new() -> Self {
        Self {
            scope: String::new(),
            quote: None,
            current: ContextKey::default(),
            drafts: HashMap::new(),
        }
    }

    pub(crate) fn scope(&self) -> &str {
        &self.scope
    }

    pub(crate) fn quote(&self) -> Option<&Anchor> {
        self.quote.as_ref()
    }

    fn scope_key(scope: &str) -> ContextKey {
        ContextKey {
            workspace: scope.to_owned(),
            id: String::new(),
            label: String::new(),
        }
    }

    fn restore(&self, key: &ContextKey) -> Draft {
        self.drafts.get(key).cloned().unwrap_or_default()
    }

    pub(crate) fn remember(&mut self, draft: Draft) {
        self.drafts.insert(self.current.clone(), draft);
    }

    pub(crate) fn switch_scope(&mut self, scope: String, current: Draft) -> Draft {
        self.remember(current);
        self.quote = None;
        self.scope = scope;
        self.current = Self::scope_key(&self.scope);
        self.restore(&self.current)
    }

    pub(crate) fn select_quote(&mut self, anchor: Anchor, current: Draft) -> Draft {
        self.remember(current);
        self.scope = anchor.workspace.clone();
        self.current = anchor.key();
        self.quote = Some(anchor);
        self.restore(&self.current)
    }

    pub(crate) fn clear_quote(&mut self, current: Draft) -> Draft {
        let Some(anchor) = self.quote.take() else {
            return current;
        };
        self.remember(current);
        self.scope = anchor.workspace;
        self.current = Self::scope_key(&self.scope);
        self.restore(&self.current)
    }

    pub(crate) fn clear_current_after_send(&mut self) {
        self.drafts.insert(self.current.clone(), Draft::default());
    }

    pub(crate) fn outgoing_message(&self, body_lf: &str) -> String {
        let Some(anchor) = self.quote.as_ref() else {
            if self.scope.is_empty() {
                return body_lf.to_owned();
            }
            return with_context_prefix(&self.scope, "", "", body_lf);
        };
        with_context_prefix(&anchor.workspace, &anchor.id, &anchor.label, body_lf)
    }
}

#[derive(Serialize)]
struct ContextPayload<'a> {
    workspace: &'a str,
    id: &'a str,
    label: &'a str,
}

fn with_context_prefix(workspace: &str, id: &str, label: &str, body_lf: &str) -> String {
    let encoded = serde_json::to_string(&ContextPayload {
        workspace,
        id,
        label,
    })
    .unwrap_or_default();
    format!("{CONTEXT_PREFIX} {encoded}\n{body_lf}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(text: &str, start: usize, end: usize) -> Draft {
        Draft {
            text: text.to_owned(),
            selection_start: start,
            selection_end: end,
        }
    }

    #[test]
    fn contexts_save_and_restore_drafts_and_selection() {
        let mut composer = Composer::new();
        composer.remember(draft("全局草稿", 2, 4));
        let project = composer.switch_scope("BLTINC".to_owned(), draft("全局草稿", 2, 4));
        assert!(project.text.is_empty());
        composer.remember(draft("项目草稿", 1, 3));
        let global = composer.switch_scope(String::new(), draft("项目草稿", 1, 3));
        assert_eq!(global, draft("全局草稿", 2, 4));
        let project = composer.switch_scope("BLTINC".to_owned(), draft("全局草稿", 2, 4));
        assert_eq!(project, draft("项目草稿", 1, 3));
    }

    #[test]
    fn quote_keeps_its_anchor_and_returns_to_project() {
        let mut composer = Composer::new();
        let project = composer.switch_scope("BLTINC".to_owned(), Draft::default());
        assert!(project.text.is_empty());
        composer.remember(draft("项目草稿", 0, 0));
        let anchor = Anchor {
            workspace: "BLTINC".to_owned(),
            id: "build".to_owned(),
            label: "核对日常版更新 · 先用你平时的入口复测。".to_owned(),
        };
        let quoted = composer.select_quote(anchor.clone(), draft("项目草稿", 0, 0));
        assert!(quoted.text.is_empty());
        assert_eq!(composer.quote(), Some(&anchor));
        let returned = composer.clear_quote(draft("引用草稿", 3, 5));
        assert_eq!(returned, draft("项目草稿", 0, 0));
        assert_eq!(composer.scope(), "BLTINC");
        assert!(composer.quote().is_none());
    }

    #[test]
    fn global_without_quote_stays_raw_and_context_is_json_encoded() {
        let mut composer = Composer::new();
        assert_eq!(composer.outgoing_message("原文"), "原文");
        composer.switch_scope("BLTINC".to_owned(), Draft::default());
        assert_eq!(
            composer.outgoing_message("原文"),
            "[讨论上下文，仅定位，不代表同意执行] {\"workspace\":\"BLTINC\",\"id\":\"\",\"label\":\"\"}\n原文"
        );
        composer.select_quote(
            Anchor {
                workspace: "Relay".to_owned(),
                id: "build".to_owned(),
                label: "含 \"引号\"\n与换行".to_owned(),
            },
            Draft::default(),
        );
        assert_eq!(
            composer.outgoing_message("原文"),
            "[讨论上下文，仅定位，不代表同意执行] {\"workspace\":\"Relay\",\"id\":\"build\",\"label\":\"含 \\\"引号\\\"\\n与换行\"}\n原文"
        );
    }
}
