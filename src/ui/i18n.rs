//! 极简多语言：调用点直接给出中英两份字符串，按 `[gui] language` 选一份。
//!
//! 这样不需要资源文件，也不会漏翻译——新增文案时必须同时写两种语言。

use crate::config::Language;

/// 按语言取字符串。
pub fn t(language: Language, zh: &'static str, en: &'static str) -> &'static str {
    match language {
        Language::Zh => zh,
        Language::En => en,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_by_language() {
        assert_eq!(t(Language::Zh, "设置", "Settings"), "设置");
        assert_eq!(t(Language::En, "设置", "Settings"), "Settings");
    }
}
