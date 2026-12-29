//! `utils/outline_markdown.py`: find where a heading line ends and put
//! tables and lists written on one line back on their own lines.
//!
//! Offsets are byte offsets; every slice point comes from a regex match or
//! a char boundary, as the Python code's indexes come from matches.

use std::sync::LazyLock;

use fancy_regex::Regex as FRegex;
use regex::Regex;

const TITLE_SMALL_WORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "but", "by", "for", "from", "in", "into", "is", "nor", "of", "on", "onto", "or", "over",
    "per", "so", "the", "to", "up", "via", "vs", "was", "were", "with", "yet",
];
const SENTENCE_OPENERS: &[&str] = &[
    "a", "after", "across", "an", "at", "by", "during", "each", "every", "for", "in", "it", "its", "our", "over", "since", "that",
    "the", "these", "this", "those", "we",
];
const WORD_STRIP: &[char] =
    &['"', '\'', '“', '”', '‘', '’', '(', ')', '[', ']', '{', '}', '.', ',', ';', ':', '!', '?', '—', '–', '-'];

#[allow(clippy::unwrap_used)]
static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:[$€£]?\d[\d,.:%/–-]*\w{0,2})$").unwrap());
#[allow(clippy::unwrap_used)]
static SENTENCE_END: LazyLock<FRegex> = LazyLock::new(|| FRegex::new(r#"[.!?]["'’”)\]]*(?=\s|$)"#).unwrap());
#[allow(clippy::unwrap_used)]
static GLUED_SENTENCE: LazyLock<FRegex> =
    LazyLock::new(|| FRegex::new(r"(?:(?<=[a-z]{3})|(?<=\d{4}))(?=[A-Z](?:[a-z]|\s|$))").unwrap());
#[allow(clippy::unwrap_used)]
static DASH_THEN_PROSE: LazyLock<FRegex> = LazyLock::new(|| FRegex::new(r"\s[—–]\s+(?=[a-z])").unwrap());
#[allow(clippy::unwrap_used)]
static INLINE_BREAK: LazyLock<FRegex> =
    LazyLock::new(|| FRegex::new(r"(?i)\s{2,}|<br\s*/?>|<(?:table|thead|tbody|tr|p|div|ul|ol)\b|\s(?=#{1,6}\s)").unwrap());
#[allow(clippy::unwrap_used)]
static INLINE_BREAK_SPLIT: LazyLock<FRegex> = LazyLock::new(|| FRegex::new(r"(?i)\s{2,}|<br\s*/?>|\s(?=#{1,6}\s)").unwrap());
#[allow(clippy::unwrap_used)]
static TABLE_SEPARATOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\|(?:\s*:?-{3,}:?\s*\|)+").unwrap());
#[allow(clippy::unwrap_used)]
static BULLET: LazyLock<FRegex> = LazyLock::new(|| FRegex::new(r"(?:^|(?<=\s))([-*+•])\s+(?=\S)").unwrap());
#[allow(clippy::unwrap_used)]
static NUMBERED_ITEM: LazyLock<FRegex> = LazyLock::new(|| FRegex::new(r"(?:^|(?<=\s))(\d{1,2})[.)]\s+(?=\S)").unwrap());
#[allow(clippy::unwrap_used)]
static SLIDE_COUNT_COMMENTARY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\s*\b(?:With|Since|Given|Because)\s+(?:there\s+(?:are|is)\s+)?(?:only|just)\s+\d+\s+slides?\b[^.!?\n]*[.!?]?(?:\s*Instead,?\s+use\s*:[^\n]*)?",
    )
    .unwrap()
});
#[allow(clippy::unwrap_used)]
static WORDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\S+").unwrap());
#[allow(clippy::unwrap_used)]
static TABLE_ROW_BODY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(\|.*\|)").unwrap());
#[allow(clippy::unwrap_used)]
static CELL_JOIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\|\s+\|").unwrap());
#[allow(clippy::unwrap_used)]
static HEADING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(#{1,6})\s*(.*)$").unwrap());
#[allow(clippy::unwrap_used)]
static LEADING_DASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[—–]\s*").unwrap());

/// A match as `(start, end, group 1)`.
#[derive(Debug, Clone)]
struct M {
    start: usize,
    end: usize,
    g1: String,
}

fn fancy_all(re: &FRegex, text: &str, from: usize) -> Vec<M> {
    let mut out = Vec::new();
    let mut pos = from;
    while pos <= text.len() {
        let Ok(Some(c)) = re.captures_from_pos(text, pos) else { break };
        let Some(m) = c.get(0) else { break };
        out.push(M { start: m.start(), end: m.end(), g1: c.get(1).map(|g| g.as_str().to_owned()).unwrap_or_default() });
        pos = if m.end() == m.start() { next_char(text, m.end()) } else { m.end() };
    }
    out
}

fn fancy_first(re: &FRegex, text: &str) -> Option<(usize, usize)> {
    re.find(text).ok().flatten().map(|m| (m.start(), m.end()))
}

fn next_char(text: &str, at: usize) -> usize {
    text[at..].chars().next().map_or(text.len() + 1, |c| at + c.len_utf8())
}

fn clean_word(word: &str) -> &str {
    word.trim_matches(WORD_STRIP)
}

fn is_number(word: &str) -> bool {
    NUMBER.is_match(word)
}

fn first_is_lower(s: &str) -> bool {
    s.chars().next().is_some_and(char::is_lowercase)
}

fn first_is_upper(s: &str) -> bool {
    s.chars().next().is_some_and(char::is_uppercase)
}

fn starts_sentence(words: &[&str], max_capitalized: usize) -> bool {
    let mut capitalized = 0;
    let opener = SENTENCE_OPENERS.contains(&clean_word(words[0]).to_lowercase().as_str());
    let mut seen_lowercase = opener;
    for word in words.iter().skip(1).take(3 + max_capitalized) {
        if matches!(*word, "—" | "–" | "-") {
            return false;
        }
        let cleaned = clean_word(word);
        if cleaned.is_empty() {
            continue;
        }
        if is_number(cleaned) {
            if !seen_lowercase {
                return false;
            }
            if word.ends_with(',') {
                return true;
            }
            continue;
        }
        if first_is_lower(cleaned) {
            if !TITLE_SMALL_WORDS.contains(&cleaned.to_lowercase().as_str()) {
                return true;
            }
            seen_lowercase = true;
            continue;
        }
        if opener && capitalized == 0 && word.ends_with(',') {
            return true;
        }
        capitalized += 1;
        if capitalized > max_capitalized {
            return false;
        }
    }
    false
}

fn sentence_start(text: &str) -> Option<usize> {
    fancy_first(&SENTENCE_END, text)?;
    let dash = fancy_first(&DASH_THEN_PROSE, text);
    let limit = dash.map_or(text.len(), |d| d.0);
    let tokens: Vec<(usize, &str)> = WORDS.find_iter(text).map(|m| (m.start(), m.as_str())).collect();
    let words: Vec<&str> = tokens.iter().map(|t| t.1).collect();
    for (index, (start, word)) in tokens.iter().enumerate() {
        if *start >= limit {
            break;
        }
        for glued in fancy_all(&GLUED_SENTENCE, word, 0) {
            let mut rest = vec![&word[glued.start..]];
            rest.extend_from_slice(&words[index + 1..]);
            if starts_sentence(&rest, 1) {
                return Some(start + glued.start);
            }
        }
        if index == 0 {
            continue;
        }
        let cleaned = clean_word(word);
        if cleaned.is_empty() || !(first_is_upper(cleaned) || is_number(cleaned)) {
            continue;
        }
        if first_is_lower(clean_word(words[index - 1])) {
            continue;
        }
        if starts_sentence(&words[index..], 0) {
            return Some(*start);
        }
    }
    dash.map(|d| d.0)
}

fn drop_repeated_tail(heading: &str) -> (String, String) {
    let words: Vec<&str> = heading.split_whitespace().collect();
    let keys: Vec<String> = words.iter().map(|w| clean_word(w).to_lowercase()).collect();
    for size in (1..=words.len() / 2).rev() {
        if size == 1 && !first_is_upper(words[words.len() - 1]) {
            continue;
        }
        let tail = &keys[keys.len() - size..];
        let head = &keys[..keys.len() - size];
        if head.len() >= size && (0..=head.len() - size).any(|i| &head[i..i + size] == tail) {
            return (words[..words.len() - size].join(" "), words[words.len() - size..].join(" "));
        }
    }
    (heading.to_owned(), String::new())
}

fn bullets(text: &str) -> Vec<M> {
    fancy_all(&BULLET, text, 0)
        .into_iter()
        .filter(|m| {
            let before_digit = text[..m.start].trim_end().chars().last().is_some_and(char::is_numeric);
            let after_digit = text[m.end..].chars().next().is_some_and(char::is_numeric);
            !(before_digit && after_digit)
        })
        .collect()
}

fn first_list_marker(text: &str) -> Option<usize> {
    let b = bullets(text);
    if let Some(first) = b.first()
        && (first.g1 == "•" || b.len() >= 2)
    {
        return Some(first.start);
    }
    let numbers = fancy_all(&NUMBERED_ITEM, text, 0);
    if numbers.len() >= 2 && numbers[0].g1 == "1" && numbers[1].g1 == "2" {
        return Some(numbers[0].start);
    }
    None
}

const TRAILING_SEPARATORS: &[char] = &['-', '–', '—', ':', ';', ',', '|'];

fn strip_trailing_separators(text: &str) -> &str {
    text.trim_end_matches(|c: char| c.is_whitespace() || TRAILING_SEPARATORS.contains(&c))
}

/// `split_heading_line`: `(heading, rest)` of a heading line (without `#`).
#[must_use]
pub fn split_heading_line(text: &str) -> (String, String) {
    let text = text.trim();
    let mut cut = text.len();
    if let Some((s, _)) = fancy_first(&INLINE_BREAK, text) {
        cut = s;
    }
    if TABLE_SEPARATOR.is_match(text)
        && text[..cut].contains('|')
        && let Some(i) = text.find('|')
    {
        cut = i;
    }
    if let Some(ls) = first_list_marker(&text[..cut])
        && ls > 0
    {
        cut = ls;
    }
    let mut heading = text[..cut].to_owned();
    let mut rest = text[cut..].to_owned();
    if let Some(ss) = sentence_start(&heading)
        && ss > 0
    {
        rest = format!("{}{rest}", &heading[ss..]);
        heading.truncate(ss);
        let (h, repeated) = drop_repeated_tail(&heading);
        heading = h;
        if !repeated.is_empty() {
            rest = format!("{repeated} {rest}");
        }
    }
    let heading = strip_trailing_separators(heading.trim());
    if heading.is_empty() {
        return (text.to_owned(), String::new());
    }
    (heading.to_owned(), LEADING_DASH.replace(rest.trim(), "").into_owned())
}

/// `strip_slide_count_commentary`.
#[must_use]
pub fn strip_slide_count_commentary(content: &str) -> String {
    let stripped = SLIDE_COUNT_COMMENTARY.replace_all(content, "");
    let stripped = stripped.trim();
    if stripped.is_empty() { content.to_owned() } else { stripped.to_owned() }
}

fn restore_table(text: &str) -> Option<Vec<String>> {
    let sep = TABLE_SEPARATOR.find(text)?;
    let before = text[..sep.start()].trim_end();
    if !before.ends_with('|') {
        return None;
    }
    let header_start = before.find('|')?;
    let tail = &text[sep.end()..];
    let body = TABLE_ROW_BODY.captures(tail);
    let rows_text = body.as_ref().and_then(|c| c.get(1)).map_or("", |m| m.as_str());
    let body_end = body.as_ref().and_then(|c| c.get(0)).map_or(0, |m| m.end());
    let after = &tail[body_end..];
    let mut rows = vec![before[header_start..].to_owned(), sep.as_str().to_owned()];
    if !rows_text.is_empty() {
        rows.extend(CELL_JOIN.replace_all(rows_text, "|\n|").split('\n').map(str::to_owned));
    }
    Some(vec![before[..header_start].trim().to_owned(), rows.join("\n"), after.trim().to_owned()])
}

fn restore_list(text: &str) -> Option<Vec<String>> {
    let start = first_list_marker(text)?;
    let b = bullets(text);
    let numbered = b.first().is_none_or(|f| f.start != start);
    let markers: Vec<M> = if numbered {
        fancy_all(&NUMBERED_ITEM, text, start)
    } else {
        let mark = b[0].g1.clone();
        b.into_iter().filter(|m| m.g1 == mark).collect()
    };
    let mut ends: Vec<usize> = markers.iter().skip(1).map(|m| m.start).collect();
    ends.push(text.len());
    let items: Vec<&str> = markers.iter().zip(ends).map(|(m, end)| text[m.end..end].trim()).filter(|i| !i.is_empty()).collect();
    let lines: Vec<String> = items
        .iter()
        .enumerate()
        .map(|(i, item)| if numbered { format!("{}. {item}", i + 1) } else { format!("- {item}") })
        .collect();
    Some(vec![text[..start].trim().to_owned(), lines.join("\n")])
}

fn restore_block(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    // What is still to do, the first last, and whether it is done but for its turn.
    let mut left = vec![(text.to_owned(), false)];
    while let Some((text, done)) = left.pop() {
        if done {
            out.push(text);
            continue;
        }
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        if let Some(c) = HEADING.captures(text) {
            let (title, rest) = split_heading_line(c.get(2).map_or("", |m| m.as_str()));
            out.push(format!("{} {title}", &c[1]));
            left.push((rest, false));
        } else if let Some(parts) = restore_table(text).or_else(|| restore_list(text)) {
            // Before, the table or list itself, and after it.
            left.extend(parts.into_iter().zip([false, true, false]).rev());
        } else {
            out.push(text.to_owned());
        }
    }
    out
}

/// `restore_flattened_markdown`.
#[must_use]
pub fn restore_flattened_markdown(content: &str) -> String {
    let text = content.trim();
    if text.is_empty() || text.contains('\n') {
        return content.to_owned();
    }
    let mut blocks = Vec::new();
    let mut last = 0;
    for m in fancy_all(&INLINE_BREAK_SPLIT, text, 0) {
        blocks.extend(restore_block(&text[last..m.start]));
        last = m.end;
    }
    blocks.extend(restore_block(&text[last..]));
    blocks.into_iter().filter(|b| !b.is_empty()).collect::<Vec<_>>().join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_glued_heading() {
        assert_eq!(
            split_heading_line("Quarterly Team ReviewThe team closed the quarter well."),
            ("Quarterly Team Review".into(), "The team closed the quarter well.".into())
        );
        assert_eq!(split_heading_line("Coffee 2026"), ("Coffee 2026".into(), String::new()));
    }

    #[test]
    fn restores_many_blocks() {
        assert_eq!(restore_flattened_markdown(&"# a. B c ".repeat(5_000)).matches("# ").count(), 5_000);
        for text in ["| a | |---| b ", "- | a | |---| ", "#", "a - b 1. c "] {
            assert!(!restore_flattened_markdown(&text.repeat(5_000)).is_empty());
        }
    }

    #[test]
    fn restores_lists() {
        assert_eq!(restore_flattened_markdown("## Agenda - one - two"), "## Agenda\n\n- one\n- two");
    }
}
