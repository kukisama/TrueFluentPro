//! 轻量零依赖 Markdown 块级解析器（用于「关于」页渲染更新日志 `.md`）。

use std::path::PathBuf;

/// 编译期默认内嵌的独立输入法更新日志。
pub const EMBEDDED_CHANGELOG_MD: &str = include_str!("../../../CHANGELOG.md");

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMdBlock {
    /// 0=H1, 1=H2, 2=H3, 3=Bullet, 4=Rule, 5=Paragraph, 6=Code
    pub kind: i32,
    pub prefix: String,
    pub text: String,
}

/// 优先读取当前可执行文件同目录的 `CHANGELOG.md`，若不存在则回退编译期内嵌日志。
pub fn load_changelog_markdown() -> (String, String) {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidates: [PathBuf; 2] = [dir.join("CHANGELOG.md"), dir.join("README.md")];
            for path in candidates {
                if let Ok(raw) = std::fs::read_to_string(&path) {
                    if !raw.trim().is_empty() {
                        return (raw, format!("本地文件：{}", path.display()));
                    }
                }
            }
        }
    }
    (
        EMBEDDED_CHANGELOG_MD.to_string(),
        "内置更新日志（CHANGELOG.md）".to_string(),
    )
}

/// 解析常见 Markdown 语法为结构化渲染块（支持 H1-H3、无序/有序列表、水平分隔线、围栏代码块、段落与行内粗体/代码清理）。
pub fn parse_markdown_blocks(input: &str) -> Vec<ParsedMdBlock> {
    let mut blocks = Vec::new();
    let mut in_code_fence = false;
    let mut para_buf = String::new();

    let flush_para = |buf: &mut String, out: &mut Vec<ParsedMdBlock>| {
        let trimmed = buf.trim();
        if !trimmed.is_empty() {
            out.push(ParsedMdBlock {
                kind: 5,
                prefix: String::new(),
                text: clean_inline_markdown(trimmed),
            });
        }
        buf.clear();
    };

    for raw_line in input.lines() {
        let line = raw_line.trim_end();
        let trimmed = line.trim();

        if trimmed.starts_with("```") {
            flush_para(&mut para_buf, &mut blocks);
            in_code_fence = !in_code_fence;
            continue;
        }
        if in_code_fence {
            blocks.push(ParsedMdBlock {
                kind: 6,
                prefix: String::new(),
                text: line.to_string(),
            });
            continue;
        }

        if trimmed.is_empty() {
            flush_para(&mut para_buf, &mut blocks);
            continue;
        }

        if trimmed == "---" || trimmed == "***" || trimmed == "___" {
            flush_para(&mut para_buf, &mut blocks);
            blocks.push(ParsedMdBlock {
                kind: 4,
                prefix: String::new(),
                text: String::new(),
            });
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("### ") {
            flush_para(&mut para_buf, &mut blocks);
            blocks.push(ParsedMdBlock {
                kind: 2,
                prefix: String::new(),
                text: clean_inline_markdown(rest.trim()),
            });
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("## ") {
            flush_para(&mut para_buf, &mut blocks);
            blocks.push(ParsedMdBlock {
                kind: 1,
                prefix: String::new(),
                text: clean_inline_markdown(rest.trim()),
            });
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("# ") {
            flush_para(&mut para_buf, &mut blocks);
            blocks.push(ParsedMdBlock {
                kind: 0,
                prefix: String::new(),
                text: clean_inline_markdown(rest.trim()),
            });
            continue;
        }

        if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("• "))
        {
            flush_para(&mut para_buf, &mut blocks);
            blocks.push(ParsedMdBlock {
                kind: 3,
                prefix: "•".into(),
                text: clean_inline_markdown(rest.trim()),
            });
            continue;
        }

        // 有序列表（如 "1. xxx"）
        if let Some((num, rest)) = split_ordered_item(trimmed) {
            flush_para(&mut para_buf, &mut blocks);
            blocks.push(ParsedMdBlock {
                kind: 3,
                prefix: format!("{num}."),
                text: clean_inline_markdown(rest.trim()),
            });
            continue;
        }

        if !para_buf.is_empty() {
            para_buf.push(' ');
        }
        para_buf.push_str(trimmed);
    }

    flush_para(&mut para_buf, &mut blocks);
    blocks
}

fn split_ordered_item(s: &str) -> Option<(&str, &str)> {
    let dot = s.find(". ")?;
    let num = &s[..dot];
    if !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit()) {
        Some((num, &s[dot + 2..]))
    } else {
        None
    }
}

/// 清理行内 Markdown 标记（`**加粗**`、`` `代码` ``、`[文字](链接)`）为清爽可读文本。
fn clean_inline_markdown(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        // [label](url) -> label (url)
        if chars[i] == '[' {
            if let Some(close_bracket) = chars[i + 1..].iter().position(|&c| c == ']') {
                let close_b = i + 1 + close_bracket;
                if close_b + 1 < chars.len() && chars[close_b + 1] == '(' {
                    if let Some(close_paren) = chars[close_b + 2..].iter().position(|&c| c == ')') {
                        let label: String = chars[i + 1..close_b].iter().collect();
                        out.push_str(&label);
                        i = close_b + 2 + close_paren + 1;
                        continue;
                    }
                }
            }
        }
        if i + 1 < chars.len() && chars[i] == '*' && chars[i + 1] == '*' {
            i += 2;
            continue;
        }
        if chars[i] == '`' {
            i += 1;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_embedded_changelog_headings_and_bullets() {
        let blocks = parse_markdown_blocks(EMBEDDED_CHANGELOG_MD);
        assert!(blocks.iter().any(|b| b.kind == 0 && b.text.contains("更新日志")));
        assert!(blocks.iter().any(|b| b.kind == 1 && b.text.contains("v1.0.2")));
        assert!(blocks.iter().any(|b| b.kind == 3 && b.prefix == "•"));
        assert!(!blocks.iter().any(|b| b.text.contains("**")));
    }
}
