//! `utils/ocr_language.py`: presentation language label -> Tesseract code.



use crate::py::py_strip;


/// `PRESENTATION_LANGUAGE_TO_TESSERACT` (keys are the upload UI's `LanguageType` values).
pub const PRESENTATION_LANGUAGE_TO_TESSERACT: &[(&str, &str)] = &[
    ("English", "eng"),
    ("Spanish (Español)", "spa"),
    ("French (Français)", "fra"),
    ("German (Deutsch)", "deu"),
    ("Portuguese (Português)", "por"),
    ("Italian (Italiano)", "ita"),
    ("Dutch (Nederlands)", "nld"),
    ("Russian (Русский)", "rus"),
    ("Chinese (Simplified - 中文, 汉语)", "chi_sim"),
    ("Chinese (Traditional - 中文, 漢語)", "chi_tra"),
    ("Japanese (日本語)", "jpn"),
    ("Korean (한국어)", "kor"),
    ("Arabic (العربية)", "ara"),
    ("Hindi (हिन्दी)", "hin"),
    ("Bengali (বাংলা)", "ben"),
    ("Polish (Polski)", "pol"),
    ("Czech (Čeština)", "ces"),
    ("Slovak (Slovenčina)", "slk"),
    ("Hungarian (Magyar)", "hun"),
    ("Romanian (Română)", "ron"),
    ("Bulgarian (Български)", "bul"),
    ("Greek (Ελληνικά)", "ell"),
    ("Serbian (Српски / Srpski)", "srp"),
    ("Croatian (Hrvatski)", "hrv"),
    ("Bosnian (Bosanski)", "bos"),
    ("Slovenian (Slovenščina)", "slv"),
    ("Finnish (Suomi)", "fin"),
    ("Swedish (Svenska)", "swe"),
    ("Danish (Dansk)", "dan"),
    ("Norwegian (Norsk)", "nor"),
    ("Icelandic (Íslenska)", "isl"),
    ("Lithuanian (Lietuvių)", "lit"),
    ("Latvian (Latviešu)", "lav"),
    ("Estonian (Eesti)", "est"),
    ("Maltese (Malti)", "mlt"),
    ("Welsh (Cymraeg)", "cym"),
    ("Irish (Gaeilge)", "gle"),
    ("Scottish Gaelic (Gàidhlig)", "gla"),
    ("Ukrainian (Українська)", "ukr"),
    ("Hebrew (עברית)", "heb"),
    ("Persian/Farsi (فارسی)", "fas"),
    ("Turkish (Türkçe)", "tur"),
    ("Kurdish (Kurdî / کوردی)", "kmr"),
    ("Pashto (پښتو)", "pus"),
    ("Dari (دری)", "prs"),
    ("Uzbek (Oʻzbek)", "uzb"),
    ("Kazakh (Қазақша)", "kaz"),
    ("Tajik (Тоҷикӣ)", "tgk"),
    ("Turkmen (Türkmençe)", "tuk"),
    ("Azerbaijani (Azərbaycan dili)", "aze"),
    ("Urdu (اردو)", "urd"),
    ("Tamil (தமிழ்)", "tam"),
    ("Telugu (తెలుగు)", "tel"),
    ("Marathi (मराठी)", "mar"),
    ("Punjabi (ਪੰਜਾਬੀ / پنجابی)", "pan"),
    ("Gujarati (ગુજરાતી)", "guj"),
    ("Malayalam (മലയാളം)", "mal"),
    ("Kannada (ಕನ್ನಡ)", "kan"),
    ("Odia (ଓଡ଼ିଆ)", "ori"),
    ("Sinhala (සිංහල)", "sin"),
    ("Nepali (नेपाली)", "nep"),
    ("Thai (ไทย)", "tha"),
    ("Vietnamese (Tiếng Việt)", "vie"),
    ("Lao (ລາວ)", "lao"),
    ("Khmer (ភាសាខ្មែរ)", "khm"),
    ("Burmese (မြန်မာစာ)", "mya"),
    ("Tagalog/Filipino (Tagalog/Filipino)", "tgl"),
    ("Javanese (Basa Jawa)", "jav"),
    ("Sundanese (Basa Sunda)", "sun"),
    ("Malay (Bahasa Melayu)", "msa"),
    ("Mongolian (Монгол)", "mon"),
    ("Swahili (Kiswahili)", "swa"),
    ("Hausa (Hausa)", "hau"),
    ("Yoruba (Yorùbá)", "yor"),
    ("Igbo (Igbo)", "ibo"),
    ("Amharic (አማርኛ)", "amh"),
    ("Zulu (isiZulu)", "zul"),
    ("Xhosa (isiXhosa)", "xho"),
    ("Shona (ChiShona)", "sna"),
    ("Somali (Soomaaliga)", "som"),
    ("Basque (Euskara)", "eus"),
    ("Catalan (Català)", "cat"),
    ("Galician (Galego)", "glg"),
    ("Quechua (Runasimi)", "que"),
    ("Nahuatl (Nāhuatl)", "nah"),
    ("Hawaiian (ʻŌlelo Hawaiʻi)", "haw"),
    ("Maori (Te Reo Māori)", "mri"),
    ("Tahitian (Reo Tahiti)", "eng"),
    ("Samoan (Gagana Samoa)", "smo"),
];

/// `presentation_language_to_ocr_code`: exact label, then case-insensitive, else `eng`.
#[must_use]
pub fn presentation_language_to_ocr_code(language: Option<&str>) -> String {
    let Some(language) = language else { return "eng".to_owned() };
    let s = py_strip(language);
    if s.is_empty() {
        return "eng".to_owned();
    }
    let code = PRESENTATION_LANGUAGE_TO_TESSERACT
        .iter()
        .find(|(k, _)| *k == s)
        .or_else(|| {
            let lower = s.to_lowercase();
            PRESENTATION_LANGUAGE_TO_TESSERACT.iter().find(|(k, _)| k.to_lowercase() == lower)
        })
        .map_or("eng", |(_, v)| *v);
    if code.is_empty() || !code.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ',' | '+')) {
        return "eng".to_owned();
    }
    code.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_labels() {
        assert_eq!(PRESENTATION_LANGUAGE_TO_TESSERACT.len(), 89);
        assert_eq!(presentation_language_to_ocr_code(Some("English")), "eng");
        assert_eq!(presentation_language_to_ocr_code(Some(" french (français) ")), "fra");
        assert_eq!(presentation_language_to_ocr_code(Some("Klingon")), "eng");
        assert_eq!(presentation_language_to_ocr_code(None), "eng");
    }
}
