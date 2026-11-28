//! 全局搜索：在窗格的回看缓冲 + 当前屏幕中查找文本。
//!
//! 支持三种模式（可组合）：区分大小写、整词、正则。正则是一个零依赖的小引擎，
//! 覆盖常用语法：字面量、`.`、`*` `+` `?` `{m,n}`、`[...]` 字符类、`^`/`$`、
//! `|` 分支、`(...)` 分组（含 `(?:...)` 写法）以及 `\d \w \s` 等转义。

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchHit {
    /// 绝对行号：0..history_len 为回看缓冲，之后为屏幕行。
    pub row: usize,
    pub col: usize,
    pub len: usize,
}

/// 搜索模式。
#[derive(Debug, Clone, Copy, Default)]
pub struct MatchOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
}

#[derive(Debug, Default)]
pub struct SearchState {
    pub query: String,
    pub matches: Vec<MatchHit>,
    pub current: usize,
    /// 区分大小写（Alt+C 切换）。
    pub case_sensitive: bool,
    /// 整词匹配（Alt+W 切换）。
    pub whole_word: bool,
    /// 正则表达式（Alt+R 切换）。
    pub regex: bool,
    /// 正则编译错误，显示在搜索条上。
    pub error: Option<String>,
    /// 命中所属行的文本（只填前 [`PREVIEW_LIMIT`] 条），用于命中列表。
    pub previews: Vec<String>,
}

/// 命中列表最多缓存多少条整行文本。
pub const PREVIEW_LIMIT: usize = 200;

impl SearchState {
    pub fn new() -> SearchState {
        SearchState::default()
    }

    pub fn options(&self) -> MatchOptions {
        MatchOptions {
            case_sensitive: self.case_sensitive,
            whole_word: self.whole_word,
            regex: self.regex,
        }
    }

    pub fn next_match(&mut self) {
        if self.matches.is_empty() {
            return;
        }
        self.current = (self.current + 1) % self.matches.len();
    }

    pub fn prev_match(&mut self) {
        if self.matches.is_empty() {
            return;
        }
        self.current = if self.current == 0 {
            self.matches.len() - 1
        } else {
            self.current - 1
        };
    }

    pub fn current_hit(&self) -> Option<MatchHit> {
        self.matches.get(self.current).copied()
    }
}

/// 只在给定的行序列中做字面量查找（区分大小写）；测试与兼容调用用。
#[cfg(test)]
pub fn find_matches(rows: &[Vec<char>], query: &str, case_sensitive: bool) -> Vec<MatchHit> {
    find_matches_ex(
        rows,
        query,
        MatchOptions {
            case_sensitive,
            ..MatchOptions::default()
        },
    )
    .unwrap_or_default()
}

/// 按模式查找；正则有语法错误时返回 `Err`。
pub fn find_matches_ex(
    rows: &[Vec<char>],
    query: &str,
    opts: MatchOptions,
) -> Result<Vec<MatchHit>, String> {
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let regex = if opts.regex {
        Some(Regex::compile(query, opts.case_sensitive)?)
    } else {
        None
    };
    let needle: Vec<char> = if regex.is_some() {
        Vec::new()
    } else if opts.case_sensitive {
        query.chars().collect()
    } else {
        query.chars().map(fold).collect()
    };
    let mut hits = Vec::new();
    for (row_index, row) in rows.iter().enumerate() {
        match &regex {
            Some(re) => {
                let mut pos = 0;
                while pos < row.len() {
                    let Some(end) = re.ends(&re.expr, row, pos).into_iter().max() else {
                        pos += 1;
                        continue;
                    };
                    if end > pos {
                        if !opts.whole_word || boundary_ok(row, pos, end) {
                            hits.push(MatchHit {
                                row: row_index,
                                col: pos,
                                len: end - pos,
                            });
                            pos = end;
                        } else {
                            pos += 1;
                        }
                    } else {
                        pos += 1;
                    }
                }
            }
            None => {
                if needle.is_empty() {
                    return Ok(hits);
                }
                let hay: Vec<char> = if opts.case_sensitive {
                    row.clone()
                } else {
                    row.iter().map(|c| fold(*c)).collect()
                };
                let mut i = 0;
                while i + needle.len() <= hay.len() {
                    if hay[i..i + needle.len()] == needle[..] {
                        let end = i + needle.len();
                        if !opts.whole_word || boundary_ok(row, i, end) {
                            hits.push(MatchHit {
                                row: row_index,
                                col: i,
                                len: needle.len(),
                            });
                            i = end;
                            continue;
                        }
                    }
                    i += 1;
                }
            }
        }
    }
    Ok(hits)
}

fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// 整词匹配：命中两端不能紧邻单词字符。
fn boundary_ok(row: &[char], start: usize, end: usize) -> bool {
    let left = start == 0 || !is_word(row[start - 1]);
    let right = end >= row.len() || !is_word(row[end]);
    left && right
}

// ---------- 小型正则引擎 ----------

#[derive(Debug, Clone)]
enum ClassItem {
    Range(char, char),
    Digit,
    NotDigit,
    Word,
    NotWord,
    Space,
    NotSpace,
}

#[derive(Debug, Clone)]
enum Expr {
    Empty,
    Char(char),
    Any,
    Class {
        negated: bool,
        items: Vec<ClassItem>,
    },
    Start,
    End,
    Seq(Vec<Expr>),
    Alt(Vec<Expr>),
    Repeat {
        expr: Box<Expr>,
        min: usize,
        max: Option<usize>,
    },
}

struct Regex {
    expr: Expr,
    case_sensitive: bool,
}

impl Regex {
    fn compile(pattern: &str, case_sensitive: bool) -> Result<Regex, String> {
        let chars: Vec<char> = pattern.chars().collect();
        let mut parser = PatternParser {
            chars,
            pos: 0,
        };
        let expr = parser.parse_alt()?;
        if parser.pos < parser.chars.len() {
            return Err(format!(
                "正则无效：第 {} 个字符 `{}` 多余",
                parser.pos + 1,
                parser.chars[parser.pos]
            ));
        }
        Ok(Regex {
            expr,
            case_sensitive,
        })
    }

    fn char_eq(&self, a: char, b: char) -> bool {
        if self.case_sensitive {
            a == b
        } else {
            fold(a) == fold(b)
        }
    }

    fn class_matches(&self, negated: bool, items: &[ClassItem], c: char) -> bool {
        let hit = items.iter().any(|item| match item {
            ClassItem::Range(lo, hi) => {
                let (c, lo, hi) = if self.case_sensitive {
                    (c, *lo, *hi)
                } else {
                    (fold(c), fold(*lo), fold(*hi))
                };
                lo <= c && c <= hi
            }
            ClassItem::Digit => c.is_ascii_digit(),
            ClassItem::NotDigit => !c.is_ascii_digit(),
            ClassItem::Word => is_word(c),
            ClassItem::NotWord => !is_word(c),
            ClassItem::Space => c.is_whitespace(),
            ClassItem::NotSpace => !c.is_whitespace(),
        });
        hit != negated
    }

    /// 从 `pos` 开始匹配，返回所有可能的结束位置（已排序去重）。
    fn ends(&self, expr: &Expr, chars: &[char], pos: usize) -> Vec<usize> {
        match expr {
            Expr::Empty => vec![pos],
            Expr::Char(c) => {
                if pos < chars.len() && self.char_eq(chars[pos], *c) {
                    vec![pos + 1]
                } else {
                    Vec::new()
                }
            }
            Expr::Any => {
                if pos < chars.len() {
                    vec![pos + 1]
                } else {
                    Vec::new()
                }
            }
            Expr::Class { negated, items } => {
                if pos < chars.len() && self.class_matches(*negated, items, chars[pos]) {
                    vec![pos + 1]
                } else {
                    Vec::new()
                }
            }
            Expr::Start => {
                if pos == 0 {
                    vec![pos]
                } else {
                    Vec::new()
                }
            }
            Expr::End => {
                if pos == chars.len() {
                    vec![pos]
                } else {
                    Vec::new()
                }
            }
            Expr::Seq(items) => {
                let mut positions = vec![pos];
                for item in items {
                    let mut next = Vec::new();
                    for p in positions {
                        next.extend(self.ends(item, chars, p));
                    }
                    next.sort_unstable();
                    next.dedup();
                    if next.is_empty() {
                        return next;
                    }
                    positions = next;
                }
                positions
            }
            Expr::Alt(branches) => {
                let mut out = Vec::new();
                for branch in branches {
                    out.extend(self.ends(branch, chars, pos));
                }
                out.sort_unstable();
                out.dedup();
                out
            }
            Expr::Repeat { expr, min, max } => {
                let mut out = Vec::new();
                let mut frontier = vec![pos];
                if *min == 0 {
                    out.push(pos);
                }
                // 上限：显式 max 或行宽（空匹配已被过滤，不会死循环）。
                let limit = max.unwrap_or(chars.len() + 1).min(chars.len() + 1);
                for count in 1..=limit {
                    let mut next = Vec::new();
                    for p in frontier {
                        for end in self.ends(expr, chars, p) {
                            if end != p {
                                next.push(end);
                            }
                        }
                    }
                    next.sort_unstable();
                    next.dedup();
                    if next.is_empty() {
                        break;
                    }
                    if count >= *min {
                        out.extend(next.iter().copied());
                    }
                    frontier = next;
                }
                out.sort_unstable();
                out.dedup();
                out
            }
        }
    }
}

struct PatternParser {
    chars: Vec<char>,
    pos: usize,
}

impl PatternParser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn eat(&mut self) -> Option<char> {
        let c = self.peek();
        if c.is_some() {
            self.pos += 1;
        }
        c
    }

    fn parse_alt(&mut self) -> Result<Expr, String> {
        let mut branches = vec![self.parse_seq()?];
        while self.peek() == Some('|') {
            self.pos += 1;
            branches.push(self.parse_seq()?);
        }
        Ok(if branches.len() == 1 {
            branches.pop().unwrap_or(Expr::Empty)
        } else {
            Expr::Alt(branches)
        })
    }

    fn parse_seq(&mut self) -> Result<Expr, String> {
        let mut items = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            let atom = self.parse_atom()?;
            items.push(self.parse_quant(atom)?);
        }
        Ok(match items.len() {
            0 => Expr::Empty,
            1 => items.pop().unwrap_or(Expr::Empty),
            _ => Expr::Seq(items),
        })
    }

    fn parse_atom(&mut self) -> Result<Expr, String> {
        let c = self.eat().ok_or("正则无效：表达式意外结束")?;
        match c {
            '(' => {
                // 支持 `(?:...)` 非捕获组写法。
                if self.peek() == Some('?') && self.chars.get(self.pos + 1).copied() == Some(':') {
                    self.pos += 2;
                }
                let inner = self.parse_alt()?;
                if self.eat() != Some(')') {
                    return Err("正则无效：缺少 `)`".to_string());
                }
                Ok(inner)
            }
            '[' => self.parse_class(),
            '.' => Ok(Expr::Any),
            '^' => Ok(Expr::Start),
            '$' => Ok(Expr::End),
            '\\' => self.parse_escape(),
            other => Ok(Expr::Char(other)),
        }
    }

    fn parse_escape(&mut self) -> Result<Expr, String> {
        let c = self
            .eat()
            .ok_or_else(|| "正则无效：`\\` 后缺少字符".to_string())?;
        Ok(match c {
            'd' => single_class(ClassItem::Digit),
            'D' => single_class(ClassItem::NotDigit),
            'w' => single_class(ClassItem::Word),
            'W' => single_class(ClassItem::NotWord),
            's' => single_class(ClassItem::Space),
            'S' => single_class(ClassItem::NotSpace),
            'n' => Expr::Char('\n'),
            't' => Expr::Char('\t'),
            'r' => Expr::Char('\r'),
            other => Expr::Char(other),
        })
    }

    fn parse_class(&mut self) -> Result<Expr, String> {
        let negated = if self.peek() == Some('^') {
            self.pos += 1;
            true
        } else {
            false
        };
        let mut items = Vec::new();
        let mut first = true;
        loop {
            let c = self
                .eat()
                .ok_or_else(|| "正则无效：缺少 `]`".to_string())?;
            if c == ']' && !first {
                break;
            }
            first = false;
            if c == '\\' {
                let e = self
                    .eat()
                    .ok_or_else(|| "正则无效：`\\` 后缺少字符".to_string())?;
                items.push(match e {
                    'd' => ClassItem::Digit,
                    'D' => ClassItem::NotDigit,
                    'w' => ClassItem::Word,
                    'W' => ClassItem::NotWord,
                    's' => ClassItem::Space,
                    'S' => ClassItem::NotSpace,
                    'n' => ClassItem::Range('\n', '\n'),
                    't' => ClassItem::Range('\t', '\t'),
                    other => ClassItem::Range(other, other),
                });
                continue;
            }
            if self.peek() == Some('-') && self.chars.get(self.pos + 1).copied() != Some(']') {
                self.pos += 1;
                let hi = self
                    .eat()
                    .ok_or_else(|| "正则无效：范围缺少结束字符".to_string())?;
                items.push(ClassItem::Range(c, hi));
            } else {
                items.push(ClassItem::Range(c, c));
            }
        }
        Ok(Expr::Class { negated, items })
    }

    fn parse_quant(&mut self, atom: Expr) -> Result<Expr, String> {
        let Some(c) = self.peek() else {
            return Ok(atom);
        };
        let (min, max) = match c {
            '*' => {
                self.pos += 1;
                (0, None)
            }
            '+' => {
                self.pos += 1;
                (1, None)
            }
            '?' => {
                self.pos += 1;
                (0, Some(1))
            }
            '{' => match parse_braces(&self.chars[self.pos..]) {
                Some((min, max, consumed)) => {
                    self.pos += consumed;
                    (min, max)
                }
                None => return Ok(atom),
            },
            _ => return Ok(atom),
        };
        Ok(Expr::Repeat {
            expr: Box::new(atom),
            min,
            max,
        })
    }
}

fn single_class(item: ClassItem) -> Expr {
    Expr::Class {
        negated: false,
        items: vec![item],
    }
}

/// 解析 `{m}` / `{m,}` / `{m,n}`，返回 (min, max, 消耗字符数)。
fn parse_braces(chars: &[char]) -> Option<(usize, Option<usize>, usize)> {
    if chars.first() != Some(&'{') {
        return None;
    }
    let mut i = 1;
    let mut min = 0usize;
    let mut digits = 0usize;
    while let Some(c) = chars.get(i) {
        if let Some(d) = c.to_digit(10) {
            min = min.saturating_mul(10).saturating_add(d as usize);
            digits += 1;
            i += 1;
        } else {
            break;
        }
    }
    if digits == 0 {
        return None;
    }
    let max = match chars.get(i) {
        Some('}') => {
            i += 1;
            Some(min)
        }
        Some(',') => {
            i += 1;
            let mut value = 0usize;
            let mut count = 0usize;
            while let Some(c) = chars.get(i) {
                if let Some(d) = c.to_digit(10) {
                    value = value.saturating_mul(10).saturating_add(d as usize);
                    count += 1;
                    i += 1;
                } else {
                    break;
                }
            }
            if chars.get(i) != Some(&'}') {
                return None;
            }
            i += 1;
            if count == 0 {
                None
            } else {
                Some(value)
            }
        }
        _ => return None,
    };
    Some((min, max, i))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(text: &str) -> Vec<char> {
        text.chars().collect()
    }

    #[test]
    fn finds_all_occurrences() {
        let rows = vec![row("foo bar foo"), row("nothing"), row("FOO")];
        let hits = find_matches(&rows, "foo", false);
        assert_eq!(hits.len(), 3);
        assert_eq!(
            hits[0],
            MatchHit {
                row: 0,
                col: 0,
                len: 3
            }
        );
        assert_eq!(
            hits[1],
            MatchHit {
                row: 0,
                col: 8,
                len: 3
            }
        );
        assert_eq!(
            hits[2],
            MatchHit {
                row: 2,
                col: 0,
                len: 3
            }
        );
        // 区分大小写时只命中完全一致的两处。
        assert_eq!(find_matches(&rows, "foo", true).len(), 2);
    }

    #[test]
    fn navigation_wraps() {
        let mut state = SearchState::new();
        state.matches = find_matches(&[row("a"), row("a")], "a", false);
        assert_eq!(state.current, 0);
        state.next_match();
        assert_eq!(state.current, 1);
        state.next_match();
        assert_eq!(state.current, 0);
        state.prev_match();
        assert_eq!(state.current, 1);
    }

    #[test]
    fn empty_query_matches_nothing() {
        assert!(find_matches(&[row("abc")], "", false).is_empty());
    }

    #[test]
    fn whole_word_skips_substrings() {
        let rows = vec![row("cat scatter cat_1 cat")];
        let opts = MatchOptions {
            whole_word: true,
            ..MatchOptions::default()
        };
        let hits = find_matches_ex(&rows, "cat", opts).unwrap();
        // "cat scatter cat_1 cat"：第 1 个与最后一个命中；scatter 与 cat_1 不算。
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].col, 0);
        assert_eq!(hits[1].col, 18);
    }

    #[test]
    fn regex_finds_digits_and_ranges() {
        let rows = vec![row("abc 123 def 456")];
        let opts = MatchOptions {
            regex: true,
            ..MatchOptions::default()
        };
        let hits = find_matches_ex(&rows, "\\d+", opts).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!((hits[0].col, hits[0].len), (4, 3));
        assert_eq!((hits[1].col, hits[1].len), (12, 3));
        // 字符类与分支。
        let hits = find_matches_ex(&rows, "[a-c]+", opts).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!((hits[0].col, hits[0].len), (0, 3));
        let hits = find_matches_ex(&rows, "def|456", opts).unwrap();
        assert_eq!(hits.len(), 2);
    }

    #[test]
    fn regex_respects_case_and_braces() {
        let rows = vec![row("AB ab AAB")];
        let opts = MatchOptions {
            regex: true,
            case_sensitive: true,
            ..MatchOptions::default()
        };
        let hits = find_matches_ex(&rows, "A{2}", opts).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].col, 6);
        let opts = MatchOptions {
            regex: true,
            ..MatchOptions::default()
        };
        let hits = find_matches_ex(&rows, "ab", opts).unwrap();
        assert_eq!(hits.len(), 3, "默认不区分大小写");
    }

    #[test]
    fn invalid_regex_reports_error() {
        let rows = vec![row("abc")];
        let opts = MatchOptions {
            regex: true,
            ..MatchOptions::default()
        };
        assert!(find_matches_ex(&rows, "(", opts).is_err());
        assert!(find_matches_ex(&rows, "[a-", opts).is_err());
        assert!(find_matches_ex(&rows, "\\", opts).is_err());
    }
}
