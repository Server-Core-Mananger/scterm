//! 命令面板：模糊搜索所有已注册动作。

use crate::action::{Action, Registry};

pub struct PaletteState {
    pub query: String,
    pub selected: usize,
}

impl Default for PaletteState {
    fn default() -> Self {
        PaletteState::new()
    }
}

impl PaletteState {
    pub fn new() -> PaletteState {
        PaletteState {
            query: String::new(),
            selected: 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PaletteItem {
    pub action: Action,
    pub keys: Option<String>,
    pub score: i32,
    /// 指定时表示「用该 profile 新建标签页」，而不是执行 `action` 本身。
    pub profile: Option<String>,
    /// 指定时表示「切换到该标签页」（0 起），而不是执行 `action` 本身。
    pub tab: Option<usize>,
}

/// 按查询过滤动作（无最近使用排序；单测与简单嵌入用）。
#[cfg(test)]
pub fn filter(
    registry: &Registry,
    query: &str,
    profiles: &[String],
    tabs: &[String],
) -> Vec<PaletteItem> {
    filter_with_recent(registry, query, profiles, tabs, &[])
}

/// 带「最近使用」排序的过滤：空查询时最近用过的动作排在前面。
pub fn filter_with_recent(
    registry: &Registry,
    query: &str,
    profiles: &[String],
    tabs: &[String],
    recent: &[Action],
) -> Vec<PaletteItem> {
    let recent_rank = |action: Action| -> i32 {
        recent
            .iter()
            .position(|item| *item == action)
            .map(|index| 40 - index as i32 * 4)
            .unwrap_or(0)
    };
    let mut items: Vec<PaletteItem> = Action::all()
        .into_iter()
        .filter_map(|action| {
            let keys = registry.keys_for(action);
            // 快捷键文本也参与搜索（例如搜 "ctrl+shift" 能找到绑定项）。
            let text = format!(
                "{} {} {}",
                action.name(),
                action.id(),
                keys.as_deref().unwrap_or("")
            );
            let score = if query.is_empty() {
                recent_rank(action)
            } else {
                fuzzy_score(query, &text)? + recent_rank(action) / 4
            };
            Some(PaletteItem {
                action,
                keys,
                score,
                profile: None,
                tab: None,
            })
        })
        .collect();
    // 每个 profile 一条「新建标签页」快捷项，命令面板里可直接搜到。
    for name in profiles {
        let text = format!("新建标签页 profile {name}");
        let score = if query.is_empty() {
            0
        } else {
            match fuzzy_score(query, &text) {
                Some(score) => score - 5,
                None => continue,
            }
        };
        items.push(PaletteItem {
            action: Action::NewTab,
            keys: None,
            score,
            profile: Some(name.clone()),
            tab: None,
        });
    }
    // 每个已有标签页一条「切换到标签页」快捷项，按标题搜索。
    for (index, title) in tabs.iter().enumerate() {
        let text = format!("切换到标签页 {} {title}", index + 1);
        let score = if query.is_empty() {
            0
        } else {
            match fuzzy_score(query, &text) {
                Some(score) => score - 5,
                None => continue,
            }
        };
        items.push(PaletteItem {
            action: Action::SelectTab(index),
            keys: None,
            score,
            profile: None,
            tab: Some(index),
        });
    }
    // 有查询按得分；空查询时最近使用已经通过 score 置顶。
    if items.iter().any(|item| item.score != 0) {
        items.sort_by(|a, b| b.score.cmp(&a.score));
    }
    items
}

/// 子序列匹配：连续命中加分，单词首字母命中额外加分。
pub fn fuzzy_score(query: &str, text: &str) -> Option<i32> {
    let query: Vec<char> = query.to_lowercase().chars().collect();
    if query.is_empty() {
        return Some(0);
    }
    let hay: Vec<char> = text.to_lowercase().chars().collect();
    let mut score = 0;
    let mut qi = 0;
    let mut last_match: Option<usize> = None;

    for (i, ch) in hay.iter().enumerate() {
        if qi >= query.len() {
            break;
        }
        if *ch == query[qi] {
            score += 10;
            if let Some(last) = last_match {
                if last + 1 == i {
                    score += 15;
                }
            }
            if i == 0 || hay[i - 1] == ' ' {
                score += 20;
            }
            last_match = Some(i);
            qi += 1;
        }
    }

    if qi == query.len() {
        // 命中位置越靠前越好
        Some(score - hay.len() as i32 / 4)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::Registry;

    fn profiles() -> Vec<String> {
        vec!["scterm".to_string(), "pwsh".to_string()]
    }

    fn tabs() -> Vec<String> {
        vec!["powershell".to_string(), "cmd".to_string()]
    }

    #[test]
    fn empty_query_lists_everything() {
        let items = filter(&Registry::defaults(), "", &profiles(), &tabs());
        assert_eq!(items.len(), Action::all().len() + 2 + 2);
        assert!(items
            .iter()
            .any(|i| i.profile.as_deref() == Some("pwsh")));
        assert!(items.iter().any(|i| i.tab == Some(1)));
    }

    #[test]
    fn fuzzy_matches_subsequence() {
        assert!(fuzzy_score("sp", "左右分屏 splitPaneHorizontal").is_some());
        assert!(fuzzy_score("xyz", "左右分屏").is_none());
    }

    #[test]
    fn query_filters_and_ranks() {
        let items = filter(&Registry::defaults(), "分屏", &profiles(), &tabs());
        assert!(!items.is_empty());
        assert!(items.iter().all(|i| i.action.name().contains("分屏")));
        let first = &items[0];
        assert!(matches!(
            first.action,
            Action::SplitPane(_)
        ));
    }

    #[test]
    fn profile_shortcut_is_searchable() {
        let items = filter(&Registry::defaults(), "pwsh", &profiles(), &tabs());
        let hit = items
            .iter()
            .find(|i| i.profile.as_deref() == Some("pwsh"))
            .expect("profile 快捷项应能搜到");
        assert_eq!(hit.action, Action::NewTab);
    }

    #[test]
    fn tab_shortcut_is_searchable_by_title() {
        let items = filter(&Registry::defaults(), "cmd", &profiles(), &tabs());
        let hit = items
            .iter()
            .find(|i| i.tab == Some(1))
            .expect("标签页快捷项应能按标题搜到");
        assert_eq!(hit.action, Action::SelectTab(1));
    }

    #[test]
    fn binding_hint_is_shown() {
        let items = filter(&Registry::defaults(), "命令面板", &profiles(), &tabs());
        let item = items
            .iter()
            .find(|i| i.action == Action::CommandPalette)
            .expect("命令面板动作应在结果中");
        assert_eq!(item.keys.as_deref(), Some("Ctrl+Shift+p"));
    }

    #[test]
    fn recent_actions_are_listed_first() {
        let recent = [
            Action::SplitPane(crate::action::SplitAxis::Vertical),
            Action::Copy,
        ];
        let items = filter_with_recent(&Registry::defaults(), "", &profiles(), &tabs(), &recent);
        assert_eq!(
            items[0].action,
            Action::SplitPane(crate::action::SplitAxis::Vertical)
        );
        assert_eq!(items[1].action, Action::Copy);
    }

    #[test]
    fn shortcut_text_is_searchable() {
        let items = filter(&Registry::defaults(), "ctrl+shift+p", &profiles(), &tabs());
        assert!(items.iter().any(|i| i.action == Action::CommandPalette));
    }
}
