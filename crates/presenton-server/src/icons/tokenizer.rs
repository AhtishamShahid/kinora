//! BERT WordPiece tokenizer equivalent to what fastembed builds from the
//! model's `tokenizer.json` with Hugging Face `tokenizers` 0.22
//! (`fastembed/common/preprocessor_utils.py::load_tokenizer`):
//!
//! 1. special added tokens (`normalized: false`) are cut out of the raw text
//!    first, leftmost-longest, and map straight to their ids;
//! 2. every other piece goes through `BertNormalizer` (clean text, pad CJK
//!    ideographs, NFD + drop `Mn` marks, per-char lowercase),
//!    `BertPreTokenizer` (split on whitespace, isolate punctuation) and
//!    greedy longest-match `WordPiece` with the `##` continuation prefix;
//! 3. the ids are truncated (right) to the context length minus the two
//!    special tokens and wrapped as `[CLS] … [SEP]`.
//!
//! The Unicode tables come from the same crates `tokenizers` uses
//! (`unicode_categories`, `unicode-normalization-alignments`), so category
//! and decomposition decisions match it character for character. Padding is
//! irrelevant: fastembed pads to the longest sequence of a batch and a search
//! embeds a single query.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use unicode_categories::UnicodeCategories;
use unicode_normalization_alignments::UnicodeNormalization;

pub(crate) struct BertTokenizer {
    vocab: HashMap<Box<str>, u32>,
    unk_id: u32,
    continuing_subword_prefix: Box<str>,
    max_input_chars_per_word: usize,
    /// Special tokens matched verbatim in the raw input.
    added: Vec<(Box<str>, u32)>,
    normalizer: Normalizer,
    cls_id: u32,
    sep_id: u32,
    /// Total length including `[CLS]` and `[SEP]`.
    max_length: usize,
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Copy, Deserialize)]
struct Normalizer {
    clean_text: bool,
    handle_chinese_chars: bool,
    strip_accents: Option<bool>,
    lowercase: bool,
}

#[derive(Deserialize)]
struct TokenizerJson {
    added_tokens: Vec<AddedToken>,
    normalizer: TypedNormalizer,
    pre_tokenizer: Typed,
    post_processor: PostProcessor,
    model: WordPieceModel,
    truncation: Option<Truncation>,
}

#[derive(Deserialize)]
struct Typed {
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
struct TypedNormalizer {
    #[serde(rename = "type")]
    kind: String,
    #[serde(flatten)]
    settings: Option<Normalizer>,
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Deserialize)]
struct AddedToken {
    id: u32,
    content: String,
    #[serde(default)]
    single_word: bool,
    #[serde(default)]
    lstrip: bool,
    #[serde(default)]
    rstrip: bool,
    #[serde(default)]
    normalized: bool,
    #[serde(default)]
    special: bool,
}

#[derive(Deserialize)]
struct PostProcessor {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    special_tokens: HashMap<String, SpecialTokenIds>,
}

#[derive(Deserialize)]
struct SpecialTokenIds {
    ids: Vec<u32>,
}

#[derive(Deserialize)]
struct WordPieceModel {
    #[serde(rename = "type")]
    kind: String,
    unk_token: String,
    continuing_subword_prefix: String,
    max_input_chars_per_word: usize,
    vocab: HashMap<String, u32>,
}

#[derive(Deserialize)]
struct Truncation {
    direction: Option<String>,
}

#[derive(Deserialize)]
struct TokenizerConfig {
    model_max_length: Option<serde_json::Value>,
    max_length: Option<serde_json::Value>,
    truncation_side: Option<String>,
}

/// `_valid_context`: a positive integer (not a bool, not the 1e30 sentinel).
fn valid_context(value: Option<&serde_json::Value>) -> Option<usize> {
    let n = value?.as_u64()?;
    usize::try_from(n).ok().filter(|&n| n > 0 && i64::try_from(n).is_ok())
}

impl BertTokenizer {
    /// Read `tokenizer.json` and `tokenizer_config.json` from `model_dir`.
    pub(crate) fn load(model_dir: &Path) -> Result<Self> {
        let read = |name: &str| {
            let path = model_dir.join(name);
            std::fs::read(&path).with_context(|| format!("reading {}", path.display()))
        };
        let tokenizer: TokenizerJson =
            serde_json::from_slice(&read("tokenizer.json")?).context("parsing tokenizer.json")?;
        let config: TokenizerConfig =
            serde_json::from_slice(&read("tokenizer_config.json")?).context("parsing tokenizer_config.json")?;
        Self::from_parts(tokenizer, &config)
    }

    fn from_parts(tokenizer: TokenizerJson, config: &TokenizerConfig) -> Result<Self> {
        ensure!(tokenizer.model.kind == "WordPiece", "unsupported tokenizer model {}", tokenizer.model.kind);
        ensure!(
            tokenizer.pre_tokenizer.kind == "BertPreTokenizer",
            "unsupported pre-tokenizer {}",
            tokenizer.pre_tokenizer.kind
        );
        ensure!(tokenizer.normalizer.kind == "BertNormalizer", "unsupported normalizer {}", tokenizer.normalizer.kind);
        ensure!(
            tokenizer.post_processor.kind == "TemplateProcessing",
            "unsupported post-processor {}",
            tokenizer.post_processor.kind
        );
        let normalizer = tokenizer.normalizer.settings.context("BertNormalizer settings")?;

        // fastembed: the stricter of model_max_length / max_length.
        let max_length = [valid_context(config.model_max_length.as_ref()), valid_context(config.max_length.as_ref())]
            .into_iter()
            .flatten()
            .min()
            .context("no usable model_max_length / max_length in tokenizer_config.json")?;
        ensure!(max_length > 2, "context length {max_length} leaves no room for text");
        let side = config
            .truncation_side
            .clone()
            .or_else(|| tokenizer.truncation.as_ref().and_then(|t| t.direction.clone()))
            .unwrap_or_else(|| "right".to_owned());
        ensure!(side.eq_ignore_ascii_case("right"), "unsupported truncation side {side}");

        let mut added = Vec::new();
        for token in tokenizer.added_tokens {
            if token.normalized || token.single_word || token.lstrip || token.rstrip || !token.special {
                bail!("unsupported added token {:?}", token.content);
            }
            if !token.content.is_empty() {
                added.push((token.content.into_boxed_str(), token.id));
            }
        }

        let special = |name: &str| -> Result<u32> {
            tokenizer
                .post_processor
                .special_tokens
                .get(name)
                .and_then(|t| match t.ids.as_slice() {
                    [id] => Some(*id),
                    _ => None,
                })
                .with_context(|| format!("post-processor lacks {name}"))
        };
        let cls_id = special("[CLS]")?;
        let sep_id = special("[SEP]")?;
        let model = tokenizer.model;
        let unk_id = *model.vocab.get(&model.unk_token).context("vocabulary lacks the unk token")?;
        Ok(Self {
            vocab: model.vocab.into_iter().map(|(k, v)| (k.into_boxed_str(), v)).collect(),
            unk_id,
            continuing_subword_prefix: model.continuing_subword_prefix.into_boxed_str(),
            max_input_chars_per_word: model.max_input_chars_per_word,
            added,
            normalizer,
            cls_id,
            sep_id,
            max_length,
        })
    }

    /// Longest encoding (`[CLS]` and `[SEP]` included).
    pub(crate) fn max_length(&self) -> usize {
        self.max_length
    }

    /// Largest id `encode` can produce.
    pub(crate) fn max_id(&self) -> u32 {
        let words = self.vocab.values().copied();
        words.chain(self.added.iter().map(|(_, id)| *id)).chain([self.cls_id, self.sep_id]).max().unwrap_or(0)
    }

    /// Token ids of `text`, `[CLS]` and `[SEP]` included.
    pub(crate) fn encode(&self, text: &str) -> Vec<u32> {
        let mut ids = vec![self.cls_id];
        let budget = self.max_length - 2;
        let mut rest = text;
        while !rest.is_empty() && ids.len() <= budget {
            if let Some((start, len, id)) = self.next_added(rest) {
                self.encode_plain(&rest[..start], &mut ids);
                ids.push(id);
                rest = &rest[start + len..];
            } else {
                self.encode_plain(rest, &mut ids);
                rest = "";
            }
        }
        ids.truncate(budget + 1);
        ids.push(self.sep_id);
        ids
    }

    /// Leftmost (then longest) special token occurrence: `(byte offset, byte length, id)`.
    fn next_added(&self, text: &str) -> Option<(usize, usize, u32)> {
        for (start, _) in text.char_indices() {
            let tail = &text[start..];
            let best = self
                .added
                .iter()
                .filter(|(content, _)| tail.starts_with(&**content))
                .max_by_key(|(content, _)| content.len());
            if let Some((content, id)) = best {
                return Some((start, content.len(), *id));
            }
        }
        None
    }

    fn encode_plain(&self, text: &str, ids: &mut Vec<u32>) {
        if text.is_empty() {
            return;
        }
        let normalized = self.normalizer.apply(text);
        for word in normalized.split(char::is_whitespace) {
            let mut start = 0;
            for (i, c) in word.char_indices() {
                if is_bert_punctuation(c) {
                    self.word_piece(&word[start..i], ids);
                    self.word_piece(&word[i..i + c.len_utf8()], ids);
                    start = i + c.len_utf8();
                }
            }
            self.word_piece(&word[start..], ids);
        }
    }

    /// `WordPiece::tokenize` for one pre-tokenized word.
    fn word_piece(&self, word: &str, ids: &mut Vec<u32>) {
        if word.is_empty() {
            return;
        }
        if word.chars().count() > self.max_input_chars_per_word {
            ids.push(self.unk_id);
            return;
        }
        let first = ids.len();
        let mut candidate = String::with_capacity(word.len() + self.continuing_subword_prefix.len());
        let mut start = 0;
        while start < word.len() {
            let mut end = word.len();
            let mut found = None;
            while start < end {
                candidate.clear();
                if start > 0 {
                    candidate.push_str(&self.continuing_subword_prefix);
                }
                candidate.push_str(&word[start..end]);
                if let Some(&id) = self.vocab.get(candidate.as_str()) {
                    found = Some(id);
                    break;
                }
                end -= word[start..end].chars().next_back().map_or(1, char::len_utf8);
            }
            let Some(id) = found else {
                ids.truncate(first);
                ids.push(self.unk_id);
                return;
            };
            ids.push(id);
            start = end;
        }
    }
}

impl Normalizer {
    fn apply(self, text: &str) -> String {
        let mut chars: Vec<char> = text.chars().collect();
        if self.clean_text {
            chars.retain(|&c| !(c == '\0' || c == '\u{fffd}' || is_control(c)));
            for c in &mut chars {
                if is_whitespace(*c) {
                    *c = ' ';
                }
            }
        }
        if self.handle_chinese_chars && chars.iter().any(|&c| is_chinese_char(c)) {
            chars = chars
                .into_iter()
                .flat_map(|c| if is_chinese_char(c) { [Some(' '), Some(c), Some(' ')] } else { [Some(c), None, None] })
                .flatten()
                .collect();
        }
        if self.strip_accents.unwrap_or(self.lowercase) {
            chars = chars.into_iter().nfd().map(|(c, _)| c).filter(|c| !c.is_mark_nonspacing()).collect();
        }
        if self.lowercase {
            // Per character, as `NormalizedString::lowercase` (no final-sigma rule).
            return chars.into_iter().flat_map(char::to_lowercase).collect();
        }
        chars.into_iter().collect()
    }
}

fn is_whitespace(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r') || c.is_whitespace()
}

/// `Cc`, `Cf` or `Co`, except tab / newline / carriage return.
fn is_control(c: char) -> bool {
    !matches!(c, '\t' | '\n' | '\r') && c.is_other()
}

fn is_chinese_char(c: char) -> bool {
    matches!(
        u32::from(c),
        0x4E00..=0x9FFF
            | 0x3400..=0x4DBF
            | 0x2_0000..=0x2_A6DF
            | 0x2_A700..=0x2_B73F
            | 0x2_B740..=0x2_B81F
            | 0x2_B920..=0x2_CEAF
            | 0xF900..=0xFAFF
            | 0x2_F800..=0x2_FA1F
    )
}

fn is_bert_punctuation(c: char) -> bool {
    c.is_ascii_punctuation() || c.is_punctuation()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny() -> BertTokenizer {
        let words = ["[PAD]", "[UNK]", "[CLS]", "[SEP]", "un", "##aff", "##able", "cafe", ",", "!", "数", "hello"];
        let vocab = words.iter().zip(0u32..).map(|(w, i)| ((*w).to_owned(), i)).collect();
        let json = TokenizerJson {
            added_tokens: ["[PAD]", "[UNK]", "[CLS]", "[SEP]"]
                .iter()
                .zip(0u32..)
                .map(|(w, id)| AddedToken {
                    id,
                    content: (*w).to_owned(),
                    single_word: false,
                    lstrip: false,
                    rstrip: false,
                    normalized: false,
                    special: true,
                })
                .collect(),
            normalizer: TypedNormalizer {
                kind: "BertNormalizer".into(),
                settings: Some(Normalizer {
                    clean_text: true,
                    handle_chinese_chars: true,
                    strip_accents: None,
                    lowercase: true,
                }),
            },
            pre_tokenizer: Typed { kind: "BertPreTokenizer".into() },
            post_processor: PostProcessor {
                kind: "TemplateProcessing".into(),
                special_tokens: [("[CLS]", 2), ("[SEP]", 3)]
                    .into_iter()
                    .map(|(k, id)| (k.to_owned(), SpecialTokenIds { ids: vec![id] }))
                    .collect(),
            },
            model: WordPieceModel {
                kind: "WordPiece".into(),
                unk_token: "[UNK]".into(),
                continuing_subword_prefix: "##".into(),
                max_input_chars_per_word: 100,
                vocab,
            },
            truncation: None,
        };
        let config = TokenizerConfig {
            model_max_length: Some(512.into()),
            max_length: Some(8.into()),
            truncation_side: Some("right".into()),
        };
        BertTokenizer::from_parts(json, &config).expect("tiny tokenizer")
    }

    #[test]
    fn wordpiece_normalizer_and_specials() {
        let t = tiny();
        assert_eq!(t.encode(""), [2, 3]);
        assert_eq!(t.encode("UnAffable!"), [2, 4, 5, 6, 9, 3]);
        assert_eq!(t.encode("Café,数x"), [2, 7, 8, 10, 1, 3]);
        assert_eq!(t.encode("unx [SEP]hello"), [2, 1, 3, 11, 3]);
        assert_eq!(t.encode("[sep]"), [2, 1, 1, 1, 3]);
        // Truncated to max_length (8) including [CLS] / [SEP].
        assert_eq!(t.encode("hello hello hello hello hello hello hello hello"), [2, 11, 11, 11, 11, 11, 11, 3]);
        assert_eq!(t.encode("hello hello hello hello hello hello [SEP] hello"), [2, 11, 11, 11, 11, 11, 11, 3]);
    }

    #[test]
    fn context_length_validation() {
        assert_eq!(valid_context(Some(&serde_json::json!(128))), Some(128));
        assert_eq!(valid_context(Some(&serde_json::json!(0))), None);
        assert_eq!(valid_context(Some(&serde_json::json!(true))), None);
        assert_eq!(valid_context(Some(&serde_json::json!(1e30))), None);
        assert_eq!(valid_context(None), None);
    }
}
