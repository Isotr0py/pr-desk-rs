//! diff 行分类、行号与增删统计（UI 着色用）。

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Add,  // + 新增行（绿）
    Del,  // - 删除行（红）
    Hunk, // @@ hunk 头（蓝紫）
    Meta, // diff --git / index / --- / +++ / new file / deleted file（加粗深色底）
    Ctx,  // 上下文（灰）
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiffStats {
    pub adds: usize,
    pub dels: usize,
}

impl std::ops::AddAssign for DiffStats {
    fn add_assign(&mut self, rhs: Self) {
        self.adds += rhs.adds;
        self.dels += rhs.dels;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedFile {
    pub path: String,
    pub text: String,
    pub lines: Vec<(LineKind, String, i32)>,
    pub stats: DiffStats,
}

fn is_no_newline_marker(line: &str) -> bool {
    line.starts_with("\\ No newline at end of file")
}

pub fn classify_line(line: &str) -> LineKind {
    if line.starts_with("diff --git")
        || line.starts_with("index ")
        || line.starts_with("---")
        || line.starts_with("+++")
        || line.starts_with("new file")
        || line.starts_with("deleted file")
        || is_no_newline_marker(line)
    {
        LineKind::Meta
    } else if line.starts_with("@@") {
        LineKind::Hunk
    } else if line.starts_with('+') {
        LineKind::Add
    } else if line.starts_with('-') {
        LineKind::Del
    } else {
        LineKind::Ctx
    }
}

/// 解析 hunk 头 `@@ -old_start,old_count +new_start,new_count @@`（count 省略 = 1），
/// 返回 (old_start, new_start)。畸形头返回 None（调用方保持行号不变，不炸解析）。
fn parse_hunk_header(line: &str) -> Option<(i32, i32)> {
    // 形如 "@@ -1,3 +1,4 @@"；section 注释（@@ 之后的文字）忽略
    let inner = line.strip_prefix("@@")?.split_once("@@")?.0;
    let mut old_start = None;
    let mut new_start = None;
    for tok in inner.split_whitespace() {
        if let Some(rest) = tok.strip_prefix('-') {
            old_start = rest.split(',').next()?.trim().parse().ok();
        } else if let Some(rest) = tok.strip_prefix('+') {
            new_start = rest.split(',').next()?.trim().parse().ok();
        }
    }
    Some((old_start?, new_start?))
}

#[derive(Default)]
struct FileParser {
    in_hunk: bool,
    old_ln: i32,
    new_ln: i32,
    stats: DiffStats,
}

impl FileParser {
    fn next_line(&mut self, line: &str) -> (LineKind, i32) {
        let kind = if is_no_newline_marker(line) {
            LineKind::Meta
        } else if self.in_hunk {
            if line.starts_with("@@") {
                LineKind::Hunk
            } else if line.starts_with('+') {
                LineKind::Add
            } else if line.starts_with('-') {
                LineKind::Del
            } else {
                LineKind::Ctx
            }
        } else {
            classify_line(line)
        };

        let mut no = 0;
        match kind {
            LineKind::Hunk => {
                self.in_hunk = true;
                if let Some((old, new)) = parse_hunk_header(line) {
                    self.old_ln = old;
                    self.new_ln = new;
                }
            }
            LineKind::Add if self.in_hunk => {
                self.stats.adds += 1;
                if self.new_ln > 0 {
                    no = self.new_ln;
                    self.new_ln += 1;
                }
            }
            LineKind::Del if self.in_hunk => {
                self.stats.dels += 1;
                if self.old_ln > 0 {
                    no = self.old_ln;
                    self.old_ln += 1;
                }
            }
            LineKind::Ctx if self.in_hunk => {
                if self.new_ln > 0 && self.old_ln > 0 {
                    no = self.new_ln;
                    self.new_ln += 1;
                    self.old_ln += 1;
                }
            }
            _ => {}
        }
        (kind, no)
    }
}

fn scan_file(text: &str, mut visit: impl FnMut(LineKind, &str, i32)) -> DiffStats {
    let mut parser = FileParser::default();
    for line in text.lines() {
        let (kind, no) = parser.next_line(line);
        visit(kind, line, no);
    }
    parser.stats
}

/// 给单文件 diff 文本的每一行配真实行号（gutter 用）：
/// - add / context 行 → new 侧行号；del 行 → old 侧行号；hunk / meta 行 → 0（无行号）。
/// - hunk 头重置两侧的计数器；第一个 hunk 之前的 meta 行无行号。
/// 返回 (LineKind, 原文, 行号)，行号 0 表示「不显示」。
pub fn numbered_lines(text: &str) -> Vec<(LineKind, String, i32)> {
    let mut out = Vec::new();
    scan_file(text, |kind, line, no| {
        out.push((kind, line.to_string(), no))
    });
    out
}

/// 单文件 diff 的增删统计，不构造 UI 行数据。
pub fn file_stats(text: &str) -> DiffStats {
    scan_file(text, |_, _, _| {})
}

/// 解析完整 diff；每个文件同时带原文、UI 行数据和只统计 hunk 内容的增删数。
pub fn parse_files(diff: &str) -> Vec<ParsedFile> {
    split_files(diff)
        .into_iter()
        .map(|(path, text)| {
            let mut lines = Vec::new();
            let stats = scan_file(&text, |kind, line, no| {
                lines.push((kind, line.to_string(), no));
            });
            ParsedFile {
                path,
                text,
                lines,
                stats,
            }
        })
        .collect()
}

/// 完整 diff 的整体增删统计；文件头 `---` / `+++` 不计入。
pub fn diff_stats(diff: &str) -> DiffStats {
    split_files(diff)
        .iter()
        .fold(DiffStats::default(), |mut total, (_, text)| {
            total += file_stats(text);
            total
        })
}

fn parse_quoted_git_path(input: &str) -> Option<(String, &str)> {
    if !input.starts_with('"') {
        return None;
    }
    let bytes = input.as_bytes();
    let mut out = Vec::new();
    let mut i = 1;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                return Some((String::from_utf8_lossy(&out).into_owned(), &input[i + 1..]));
            }
            b'\\' => {
                i += 1;
                let escaped = *bytes.get(i)?;
                match escaped {
                    b'0'..=b'7' => {
                        let mut value = u16::from(escaped - b'0');
                        let mut digits = 1;
                        while digits < 3
                            && i + 1 < bytes.len()
                            && matches!(bytes[i + 1], b'0'..=b'7')
                        {
                            i += 1;
                            value = value * 8 + u16::from(bytes[i] - b'0');
                            digits += 1;
                        }
                        out.push(value as u8);
                    }
                    b'a' => out.push(0x07),
                    b'b' => out.push(0x08),
                    b't' => out.push(b'\t'),
                    b'n' => out.push(b'\n'),
                    b'v' => out.push(0x0b),
                    b'f' => out.push(0x0c),
                    b'r' => out.push(b'\r'),
                    _ => out.push(escaped),
                }
            }
            byte => out.push(byte),
        }
        i += 1;
    }
    None
}

fn parse_diff_git_path(rest: &str) -> Option<String> {
    let new = if rest.starts_with('"') {
        let (_, tail) = parse_quoted_git_path(rest)?;
        let tail = tail.trim_start();
        if tail.starts_with('"') {
            parse_quoted_git_path(tail)?.0
        } else {
            tail.trim().to_string()
        }
    } else {
        let unquoted = rest.rfind(" b/");
        let quoted = rest.rfind(" \"b/");
        let split_at = match (unquoted, quoted) {
            (Some(a), Some(b)) => a.max(b),
            (Some(i), None) | (None, Some(i)) => i,
            (None, None) => return None,
        };
        let new = rest[split_at + 1..].trim();
        if new.starts_with('"') {
            parse_quoted_git_path(new)?.0
        } else {
            new.to_string()
        }
    };
    Some(new.strip_prefix("b/").unwrap_or(&new).to_string())
}

/// 按 `diff --git` 头切分为文件块。
pub fn split_files(diff: &str) -> Vec<(String, String)> {
    let mut files: Vec<(String, String)> = Vec::new();
    let mut cur_path: Option<String> = None;
    let mut cur = String::new();
    for line in diff.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            if let (Some(p), c) = (cur_path.take(), std::mem::take(&mut cur)) {
                if !c.is_empty() {
                    files.push((p, c));
                }
            }
            cur_path = Some(parse_diff_git_path(rest).unwrap_or_else(|| rest.trim().to_string()));
        }
        if cur_path.is_some() {
            cur.push_str(line);
            cur.push('\n');
        }
    }
    if let (Some(p), c) = (cur_path.take(), std::mem::take(&mut cur)) {
        if !c.is_empty() {
            files.push((p, c));
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify() {
        assert_eq!(classify_line("+added"), LineKind::Add);
        assert_eq!(classify_line("-removed"), LineKind::Del);
        assert_eq!(classify_line("@@ -1 +1 @@"), LineKind::Hunk);
        assert_eq!(classify_line("diff --git a/x b/x"), LineKind::Meta);
        assert_eq!(classify_line("index 111..222 100644"), LineKind::Meta);
        assert_eq!(classify_line("--- a/x"), LineKind::Meta);
        assert_eq!(classify_line("+++ b/x"), LineKind::Meta);
        assert_eq!(classify_line(" context"), LineKind::Ctx);
        assert_eq!(classify_line(""), LineKind::Ctx);
        // ---/+++ 以内容行形式出现时（前导空格）不算 meta
        assert_eq!(classify_line(" --- not meta"), LineKind::Ctx);
    }

    #[test]
    fn split() {
        let diff = "diff --git a/a.py b/a.py\nindex 1..2 100644\n--- a/a.py\n+++ b/a.py\n@@ -1 +1 @@\n-x\n+y\ndiff --git a/b.py b/b.py\nindex 3..4 100644\n--- a/b.py\n+++ b/b.py\n@@ -1 +1 @@\n-m\n+n\n";
        let files = split_files(diff);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].0, "a.py");
        assert_eq!(files[1].0, "b.py");
        assert!(files[0].1.contains("-x"));
        assert!(files[1].1.contains("+n"));
    }

    #[test]
    fn hunk_header_parses_both_forms() {
        assert_eq!(parse_hunk_header("@@ -1,3 +1,4 @@"), Some((1, 1)));
        assert_eq!(parse_hunk_header("@@ -10 +20 @@ fn main()"), Some((10, 20)));
        assert_eq!(parse_hunk_header("@@ -0,0 +5,2 @@"), Some((0, 5)));
        assert_eq!(parse_hunk_header("@@ garbage"), None);
        assert_eq!(parse_hunk_header("not a hunk"), None);
    }

    #[test]
    fn numbered_lines_multi_hunk_mixed() {
        let text = "\
diff --git a/a.py b/a.py
--- a/a.py
+++ b/a.py
@@ -1,3 +1,4 @@
 ctx1
-del
+add1
+add2
 ctx2
@@ -10,2 +11,3 @@
 ctxA
-delA
+addA
";
        let lines = numbered_lines(text);
        let no: Vec<i32> = lines.iter().map(|(_, _, n)| *n).collect();
        let kinds: Vec<LineKind> = lines.iter().map(|(k, _, _)| *k).collect();
        assert_eq!(
            kinds,
            [
                LineKind::Meta,
                LineKind::Meta,
                LineKind::Meta,
                LineKind::Hunk,
                LineKind::Ctx,
                LineKind::Del,
                LineKind::Add,
                LineKind::Add,
                LineKind::Ctx,
                LineKind::Hunk,
                LineKind::Ctx,
                LineKind::Del,
                LineKind::Add,
            ]
        );
        // meta/hunk 无行号；ctx/add 用 new 侧，del 用 old 侧
        assert_eq!(no, [0, 0, 0, 0, 1, 2, 2, 3, 4, 0, 11, 11, 12]);
    }

    #[test]
    fn numbered_lines_before_first_hunk_have_no_number() {
        let lines = numbered_lines("diff --git a/x b/x\nindex 1..2\n--- a/x\n+++ b/x\n");
        assert!(lines.iter().all(|(_, _, n)| *n == 0));
    }

    #[test]
    fn split_quoted_git_paths() {
        let diff = "\
diff --git \"a/dir/a b.rs\" \"b/dir/a b.rs\"
diff --git \"a/\\346\\226\\207.rs\" \"b/\\346\\226\\207.rs\"
";
        let files = split_files(diff);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].0, "dir/a b.rs");
        assert_eq!(files[1].0, "文.rs");
    }

    #[test]
    fn hunk_plus_and_minus_content_is_not_file_header() {
        let text = "\
diff --git a/x b/x
--- a/x
+++ b/x
@@ -1,2 +1,2 @@
---old
+++new
 tail
";
        let lines = numbered_lines(text);
        let kinds: Vec<LineKind> = lines.iter().map(|(kind, _, _)| *kind).collect();
        let no: Vec<i32> = lines.iter().map(|(_, _, no)| *no).collect();
        assert_eq!(
            kinds,
            [
                LineKind::Meta,
                LineKind::Meta,
                LineKind::Meta,
                LineKind::Hunk,
                LineKind::Del,
                LineKind::Add,
                LineKind::Ctx,
            ]
        );
        assert_eq!(no, [0, 0, 0, 0, 1, 1, 2]);
        assert_eq!(parse_files(text)[0].stats, DiffStats { adds: 1, dels: 1 });
        assert_eq!(diff_stats(text), DiffStats { adds: 1, dels: 1 });
    }

    #[test]
    fn no_newline_marker_does_not_advance_line_numbers() {
        let text = "\
diff --git a/x b/x
--- a/x
+++ b/x
@@ -1 +1 @@
-old
\\ No newline at end of file
+new
\\ No newline at end of file
";
        let lines = numbered_lines(text);
        let no: Vec<i32> = lines.iter().map(|(_, _, no)| *no).collect();
        assert_eq!(no, [0, 0, 0, 0, 1, 0, 1, 0]);
        assert_eq!(lines[5].0, LineKind::Meta);
        assert_eq!(lines[7].0, LineKind::Meta);
        assert_eq!(parse_files(text)[0].stats, DiffStats { adds: 1, dels: 1 });
    }

    #[test]
    fn file_and_total_stats_cover_modified_and_new_files() {
        let diff = "\
diff --git a/old.rs b/old.rs
index 1..2 100644
--- a/old.rs
+++ b/old.rs
@@ -1,2 +1,3 @@
 ctx
-old
+new
+added
diff --git a/new.rs b/new.rs
new file mode 100644
index 0..1
--- /dev/null
+++ b/new.rs
@@ -0,0 +1,2 @@
+first
+second
";
        let files = parse_files(diff);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].stats, DiffStats { adds: 2, dels: 1 });
        assert_eq!(files[1].stats, DiffStats { adds: 2, dels: 0 });
        assert_eq!(diff_stats(diff), DiffStats { adds: 4, dels: 1 });
    }
}
