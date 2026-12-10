//! Plain-data release notes. Unknown markup stays literal, and inline links
//! are labels only: markdown never chooses a URL to open.
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mark {
    Strong,
    Code,
    Link,
}

#[derive(Default, Debug)]
pub(super) struct Line {
    pub text: String,
    pub marks: Vec<(Range<usize>, Mark)>,
}

impl Line {
    pub(super) fn parse(mut raw: &str) -> Self {
        let mut line = Self::default();
        while !raw.is_empty() {
            let marked = raw
                .strip_prefix("**")
                .and_then(|s| s.split_once("**"))
                .map(|(s, rest)| (s, rest, Mark::Strong))
                .or_else(|| {
                    raw.strip_prefix('`')?
                        .split_once('`')
                        .map(|(s, rest)| (s, rest, Mark::Code))
                })
                .or_else(|| {
                    let (label, rest) = raw.strip_prefix('[')?.split_once("](")?;
                    Some((label, rest.split_once(')')?.1, Mark::Link))
                });
            if let Some((s, rest, kind)) = marked {
                let start = line.text.len();
                line.text.push_str(s);
                if !s.is_empty() {
                    line.marks.push((start..line.text.len(), kind));
                }
                raw = rest;
            } else {
                let ch = raw.chars().next().unwrap();
                line.text.push(ch);
                raw = &raw[ch.len_utf8()..];
            }
        }
        line
    }
}

#[derive(Debug)]
pub(super) enum Block {
    Copy(Line),
    Bullet(Line),
    Subhead(Line),
}

#[derive(Default, Debug)]
pub(super) struct Document {
    pub title: Option<Line>,
    pub intro: Vec<Block>,
    pub drawers: Vec<(Line, Vec<Block>)>,
}

impl Document {
    pub(super) fn parse(md: &str) -> Self {
        let mut doc = Self::default();
        let mut block = String::new();
        let mut bullet = false;
        let flush = |doc: &mut Self, block: &mut String, bullet: bool| {
            if block.is_empty() {
                return;
            }
            let line = Line::parse(block);
            doc.blocks().push(if bullet {
                Block::Bullet(line)
            } else {
                Block::Copy(line)
            });
            block.clear();
        };
        for raw in md.lines() {
            let text = raw.trim();
            if bullet && raw.starts_with("  ") && !text.is_empty() {
                block.push(' ');
                block.push_str(text);
                continue;
            }
            flush(&mut doc, &mut block, bullet);
            bullet = false;
            if text.is_empty() {
                continue;
            }
            if let Some(h) = text.strip_prefix("#### ") {
                doc.blocks().push(Block::Subhead(Line::parse(h.trim())));
            } else if let Some(h) = text.strip_prefix("### ") {
                doc.drawers.push((Line::parse(h.trim()), Vec::new()));
            } else if let Some(h) = text.strip_prefix("## ") {
                if doc.title.is_none() && doc.drawers.is_empty() {
                    doc.title = Some(Line::parse(h.trim()));
                } else {
                    doc.drawers.push((Line::parse(h.trim()), Vec::new()));
                }
            } else if let Some(item) = text.strip_prefix("- ").or_else(|| text.strip_prefix("* ")) {
                bullet = true;
                block.push_str(item.trim());
            } else {
                block.push_str(text);
            }
        }
        flush(&mut doc, &mut block, bullet);
        if doc.title.is_none() && doc.intro.is_empty() && doc.drawers.is_empty() {
            doc.intro.push(Block::Copy(Line::parse(
                "This release brings fixes and polish. You're all set.",
            )));
        }
        doc
    }
    fn blocks(&mut self) -> &mut Vec<Block> {
        self.drawers
            .last_mut()
            .map(|(_, body)| body)
            .unwrap_or(&mut self.intro)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gpui_notes_keep_order_and_nested_bullet_text() {
        let doc = Document::parse(
            "## Changes\r\nFirst\n- **Bold**\n  continues\nLast\n### One\n#### Detail\n* `x`\n## Two",
        );
        assert_eq!(doc.title.unwrap().text, "Changes");
        assert!(
            matches!(&doc.intro[..], [Block::Copy(_), Block::Bullet(s), Block::Copy(_)] if s.text=="Bold continues")
        );
        assert_eq!(doc.drawers.len(), 2);
        assert!(matches!(
            &doc.drawers[0].1[..],
            [Block::Subhead(_), Block::Bullet(_)]
        ));
    }
    #[test]
    fn gpui_notes_only_label_links_and_keep_utf8_boundaries() {
        let s = Line::parse("λ **異** [link](file:///ignored) `ok` <b> **open");
        assert_eq!(s.text, "λ 異 link ok <b> **open");
        assert_eq!(
            s.marks
                .iter()
                .map(|(r, m)| (&s.text[r.clone()], *m))
                .collect::<Vec<_>>(),
            [
                ("異", Mark::Strong),
                ("link", Mark::Link),
                ("ok", Mark::Code)
            ]
        );
    }
    #[test]
    fn gpui_notes_have_empty_document_fallback() {
        assert!(
            matches!(&Document::parse(" \r\n").intro[..],[Block::Copy(s)] if s.text.contains("fixes and polish"))
        );
    }
}
