//! Supported languages, their names and the letters each one is written in.

// Tables copied from newspaper4k's `languages/__init__.py`.
pub(crate) static LANGUAGES: &[(&str, &str)] = &[
    ("aa", "Afar"),
    ("ab", "Abkhazian"),
    ("ae", "Avestan"),
    ("af", "Afrikaans"),
    ("ak", "Akan"),
    ("am", "Amharic"),
    ("an", "Aragonese"),
    ("ar", "Arabic"),
    ("as", "Assamese"),
    ("av", "Avaric"),
    ("ay", "Aymara"),
    ("az", "Azerbaijani"),
    ("ba", "Bashkir"),
    ("be", "Belarusian"),
    ("bg", "Bulgarian"),
    ("bh", "Bihari languages"),
    ("bi", "Bislama"),
    ("bm", "Bambara"),
    ("bn", "Bengali"),
    ("bo", "Tibetan"),
    ("br", "Breton"),
    ("bs", "Bosnian"),
    ("ca", "Catalan; Valencian"),
    ("ce", "Chechen"),
    ("ch", "Chamorro"),
    ("co", "Corsican"),
    ("cr", "Cree"),
    ("cs", "Czech"),
    ("cv", "Chuvash"),
    ("cy", "Welsh"),
    ("da", "Danish"),
    ("de", "German"),
    ("dv", "Divehi; Dhivehi; Maldivian"),
    ("dz", "Dzongkha"),
    ("ee", "Ewe"),
    ("el", "Greek, Modern (1453-)"),
    ("en", "English"),
    ("eo", "Esperanto"),
    ("es", "Spanish; Castilian"),
    ("et", "Estonian"),
    ("eu", "Basque"),
    ("fa", "Persian"),
    ("ff", "Fulah"),
    ("fi", "Finnish"),
    ("fj", "Fijian"),
    ("fo", "Faroese"),
    ("fr", "French"),
    ("fy", "Western Frisian"),
    ("ga", "Irish"),
    ("gd", "Gaelic; Scottish Gaelic"),
    ("gl", "Galician"),
    ("gn", "Guarani"),
    ("gu", "Gujarati"),
    ("gv", "Manx"),
    ("ha", "Hausa"),
    ("he", "Hebrew"),
    ("hi", "Hindi"),
    ("ho", "Hiri Motu"),
    ("hr", "Croatian"),
    ("ht", "Haitian; Haitian Creole"),
    ("hu", "Hungarian"),
    ("hy", "Armenian"),
    ("hz", "Herero"),
    ("id", "Indonesian"),
    ("ig", "Igbo"),
    ("ii", "Sichuan Yi; Nuosu"),
    ("ik", "Inupiaq"),
    ("io", "Ido"),
    ("is", "Icelandic"),
    ("it", "Italian"),
    ("iu", "Inuktitut"),
    ("ja", "Japanese"),
    ("jv", "Javanese"),
    ("ka", "Georgian"),
    ("kg", "Kongo"),
    ("ki", "Kikuyu; Gikuyu"),
    ("kj", "Kuanyama; Kwanyama"),
    ("kk", "Kazakh"),
    ("kl", "Kalaallisut; Greenlandic"),
    ("km", "Central Khmer"),
    ("kn", "Kannada"),
    ("ko", "Korean"),
    ("kr", "Kanuri"),
    ("ks", "Kashmiri"),
    ("ku", "Kurdish"),
    ("kv", "Komi"),
    ("kw", "Cornish"),
    ("ky", "Kirghiz; Kyrgyz"),
    ("la", "Latin"),
    ("lb", "Luxembourgish; Letzeburgesch"),
    ("lg", "Ganda"),
    ("li", "Limburgan; Limburger; Limburgish"),
    ("ln", "Lingala"),
    ("lo", "Lao"),
    ("lt", "Lithuanian"),
    ("lu", "Luba-Katanga"),
    ("lv", "Latvian"),
    ("mg", "Malagasy"),
    ("mh", "Marshallese"),
    ("mi", "Maori"),
    ("mk", "Macedonian"),
    ("ml", "Malayalam"),
    ("mn", "Mongolian"),
    ("mr", "Marathi"),
    ("ms", "Malay"),
    ("mt", "Maltese"),
    ("my", "Burmese"),
    ("na", "Nauru"),
    ("nb", "Bokmål, Norwegian; Norwegian Bokmål"),
    ("nd", "Ndebele, North; North Ndebele"),
    ("ne", "Nepali"),
    ("ng", "Ndonga"),
    ("nl", "Dutch; Flemish"),
    ("nn", "Norwegian Nynorsk; Nynorsk, Norwegian"),
    ("no", "Norwegian"),
    ("nr", "Ndebele, South; South Ndebele"),
    ("nv", "Navajo; Navaho"),
    ("oc", "Occitan (post 1500)"),
    ("oj", "Ojibwa"),
    ("om", "Oromo"),
    ("or", "Oriya"),
    ("os", "Ossetian; Ossetic"),
    ("pa", "Panjabi; Punjabi"),
    ("pi", "Pali"),
    ("pl", "Polish"),
    ("ps", "Pushto; Pashto"),
    ("pt", "Portuguese"),
    ("qu", "Quechua"),
    ("rm", "Romansh"),
    ("rn", "Rundi"),
    ("ro", "Romanian; Moldavian; Moldovan"),
    ("ru", "Russian"),
    ("rw", "Kinyarwanda"),
    ("sa", "Sanskrit"),
    ("sc", "Sardinian"),
    ("sd", "Sindhi"),
    ("se", "Northern Sami"),
    ("sg", "Sango"),
    ("si", "Sinhala; Sinhalese"),
    ("sk", "Slovak"),
    ("sl", "Slovenian"),
    ("sm", "Samoan"),
    ("sn", "Shona"),
    ("so", "Somali"),
    ("sq", "Albanian"),
    ("sr", "Serbian"),
    ("ss", "Swati"),
    ("st", "Sotho, Southern"),
    ("su", "Sundanese"),
    ("sv", "Swedish"),
    ("sw", "Swahili"),
    ("ta", "Tamil"),
    ("te", "Telugu"),
    ("tg", "Tajik"),
    ("th", "Thai"),
    ("ti", "Tigrinya"),
    ("tk", "Turkmen"),
    ("tl", "Tagalog"),
    ("tn", "Tswana"),
    ("to", "Tonga (Tonga Islands)"),
    ("tr", "Turkish"),
    ("ts", "Tsonga"),
    ("tt", "Tatar"),
    ("tw", "Twi"),
    ("ty", "Tahitian"),
    ("ug", "Uighur; Uyghur"),
    ("uk", "Ukrainian"),
    ("ur", "Urdu"),
    ("uz", "Uzbek"),
    ("ve", "Venda"),
    ("vi", "Vietnamese"),
    ("vo", "Volapük"),
    ("wa", "Walloon"),
    ("wo", "Wolof"),
    ("xh", "Xhosa"),
    ("yi", "Yiddish"),
    ("yo", "Yoruba"),
    ("za", "Zhuang; Chuang"),
    ("zh", "Chinese"),
    ("zu", "Zulu"),
];
pub(crate) static UNICODE_RANGES: &[(&str, &str)] = &[
    ("aa", r"\u{0600}-\u{06ff}\u{fb50}-\u{fdff}\u{fe70}-\u{fefe}"),
    ("ab", r"\u{0400}-\u{04ff}"),
    ("ae", r"\u{0600}-\u{06ff}\u{fb50}-\u{fdff}\u{fe70}-\u{fefe}"),
    ("am", r"\u{1200}-\u{137f}"),
    ("ar", r"\u{0600}-\u{06ff}\u{fb50}-\u{fdff}\u{fe70}-\u{fefe}"),
    ("as", r"\u{0980}-\u{09ff}"),
    (
        "av",
        r"\u{0400}-\u{04ff}\u{0600}-\u{06ff}\u{fb50}-\u{fdff}\u{fe70}-\u{fefe}",
    ),
    ("az", r"\u{0600}-\u{06ff}"),
    ("ba", r"\u{0400}-\u{04ff}"),
    ("be", r"\u{0400}-\u{04ff}"),
    ("bg", r"\u{0400}-\u{04ff}"),
    ("bh", r"\u{0900}-\u{097f}"),
    ("bn", r"\u{0980}-\u{09ff}"),
    ("bo", r"\u{0f00}-\u{0fff}"),
    ("bs", r"\u{0400}-\u{04ff}"),
    ("ce", r"\u{0400}-\u{04ff}"),
    ("cr", r"\u{1400}-\u{167f}"),
    ("cv", r"\u{0400}-\u{04ff}"),
    ("cy", r"\u{1680}-\u{169f}"),
    ("dv", r"\u{0f00}-\u{0fff}"),
    ("dz", r"\u{0780}-\u{07bf}\u{0f00}-\u{0fff}"),
    ("el", r"\u{0370}-\u{03ff}\u{1f00}-\u{1fff}"),
    ("fa", r"\u{0600}-\u{06ff}\u{fb50}-\u{fdff}\u{fe70}-\u{fefe}"),
    ("ff", r"\u{0600}-\u{06ff}"),
    ("ga", r"\u{1680}-\u{169f}"),
    ("gu", r"\u{0a80}-\u{0aff}"),
    ("ha", r"\u{0600}-\u{06ff}"),
    ("he", r"\u{0590}-\u{05ff}"),
    ("hi", r"\u{0900}-\u{097f}"),
    ("hy", r"\u{0530}-\u{058f}"),
    (
        "ii",
        r"\u{3100}-\u{312f}\u{31a0}-\u{31bf}\u{3200}-\u{32ff}\u{3300}-\u{33ff}\u{3400}-\u{4db5}\u{4e00}-\u{9fff}\u{a000}-\u{a48f}\u{a490}-\u{a4cf}\u{f900}-\u{faff}\u{fe30}-\u{fe4f}\u{20000}-\u{2a6d6}\u{2f800}-\u{2fa1f}",
    ),
    (
        "ja",
        r"\u{3040}-\u{309f}\u{30a0}-\u{30ff}\u{3190}-\u{319f}\u{3200}-\u{32ff}\u{3300}-\u{33ff}\u{3400}-\u{4db5}\u{4e00}-\u{9fff}\u{f900}-\u{faff}\u{fe30}-\u{fe4f}\u{20000}-\u{2a6d6}\u{2f800}-\u{2fa1f}",
    ),
    ("jv", r"\u{0600}-\u{06ff}"),
    ("ka", r"\u{10a0}-\u{10ff}"),
    ("kk", r"\u{0400}-\u{04ff}"),
    ("km", r"\u{1780}-\u{17ff}"),
    ("kn", r"\u{0c80}-\u{0cff}"),
    (
        "ko",
        r"\u{1100}-\u{11ff}\u{3130}-\u{318f}\u{3200}-\u{32ff}\u{3300}-\u{33ff}\u{3400}-\u{4db5}\u{4e00}-\u{9fff}\u{ac00}-\u{d7a3}\u{f900}-\u{faff}\u{fe30}-\u{fe4f}\u{20000}-\u{2a6d6}\u{2f800}-\u{2fa1f}",
    ),
    ("kr", r"\u{0600}-\u{06ff}\u{fb50}-\u{fdff}\u{fe70}-\u{fefe}"),
    ("ks", r"\u{0600}-\u{06ff}\u{fb50}-\u{fdff}\u{fe70}-\u{fefe}"),
    ("ku", r"\u{0600}-\u{06ff}"),
    ("kv", r"\u{0400}-\u{04ff}"),
    ("ky", r"\u{0400}-\u{04ff}\u{0600}-\u{06ff}"),
    ("lg", r"\u{0600}-\u{06ff}\u{fb50}-\u{fdff}\u{fe70}-\u{fefe}"),
    ("lo", r"\u{0e80}-\u{0eff}"),
    ("mk", r"\u{0400}-\u{04ff}"),
    ("ml", r"\u{0d00}-\u{0d7f}"),
    ("mn", r"\u{1800}-\u{18af}\u{0400}-\u{04ff}"),
    ("mr", r"\u{0900}-\u{097f}"),
    ("my", r"\u{1000}-\u{109f}"),
    ("ne", r"\u{0900}-\u{097f}"),
    ("oj", r"\u{1400}-\u{167f}"),
    ("or", r"\u{0b00}-\u{0b7f}"),
    ("os", r"\u{0400}-\u{04ff}"),
    ("pa", r"\u{0a00}-\u{0a7f}"),
    ("pi", r"\u{1000}-\u{109f}\u{1780}-\u{17ff}"),
    ("ps", r"\u{0600}-\u{06ff}\u{fb50}-\u{fdff}\u{fe70}-\u{fefe}"),
    ("ru", r"\u{0400}-\u{04ff}"),
    (
        "sa",
        r"\u{0900}-\u{097f}\u{0980}-\u{09ff}\u{0c80}-\u{0cff}\u{0d00}-\u{0d7f}\u{0f00}-\u{0fff}\u{1000}-\u{109f}",
    ),
    ("sd", r"\u{fb50}-\u{fdff}\u{fe70}-\u{fefe}"),
    ("si", r"\u{0d80}-\u{0dff}"),
    ("sr", r"\u{0400}-\u{04ff}"),
    ("sw", r"\u{0600}-\u{06ff}"),
    ("ta", r"\u{0b80}-\u{0bff}"),
    ("te", r"\u{0c00}-\u{0c7f}"),
    ("tg", r"\u{0400}-\u{04ff}"),
    ("th", r"\u{0e00}-\u{0e7f}"),
    ("ti", r"\u{1200}-\u{137f}"),
    ("tk", r"\u{0400}-\u{04ff}\u{0600}-\u{06ff}"),
    (
        "tt",
        r"\u{0400}-\u{04ff}\u{0600}-\u{06ff}\u{fb50}-\u{fdff}\u{fe70}-\u{fefe}",
    ),
    (
        "ug",
        r"\u{0400}-\u{04ff}\u{0600}-\u{06ff}\u{fb50}-\u{fdff}\u{fe70}-\u{fefe}",
    ),
    ("uk", r"\u{0400}-\u{04ff}"),
    ("ur", r"\u{0600}-\u{06ff}\u{fb50}-\u{fdff}\u{fe70}-\u{fefe}"),
    ("uz", r"\u{0400}-\u{04ff}\u{0600}-\u{06ff}"),
    ("wo", r"\u{0600}-\u{06ff}"),
    ("yi", r"\u{0590}-\u{05ff}"),
    ("za", r"\u{0400}-\u{04ff}"),
    (
        "zh",
        r"\u{3100}-\u{312f}\u{31a0}-\u{31bf}\u{3200}-\u{32ff}\u{3300}-\u{33ff}\u{3400}-\u{4db5}\u{4e00}-\u{9fff}\u{a000}-\u{a48f}\u{a490}-\u{a4cf}\u{f900}-\u{faff}\u{fe30}-\u{fe4f}\u{20000}-\u{2a6d6}\u{2f800}-\u{2fa1f}",
    ),
];

/// ISO 639-3 codes that map to a supported ISO 639-1 code.
pub(crate) static ISO639_3_TO_1: &[(&str, &str)] = &[("ckb", "ku"), ("kmr", "ku")];

/// Maps an ISO 639-3 code to its ISO 639-1 code when one is known.
pub fn normalize_language_code(code: &str) -> &str {
    ISO639_3_TO_1
        .iter()
        .find(|(k, _)| *k == code)
        .map(|(_, v)| *v)
        .unwrap_or(code)
}

/// The English name of an ISO 639-1 code.
pub fn language_name(code: &str) -> Option<&'static str> {
    LANGUAGES.iter().find(|(c, _)| *c == code).map(|(_, n)| *n)
}

/// Codes of the languages that have a stop word list, and so can be used.
pub fn available_languages() -> Vec<&'static str> {
    crate::text::STOPWORD_FILES
        .iter()
        .map(|(c, _)| *c)
        .collect()
}

/// True if `code` has a stop word list.
pub fn is_available(code: &str) -> bool {
    crate::text::STOPWORD_FILES.iter().any(|(c, _)| *c == code)
}

/// `(code, name)` of the usable languages, in the order of ISO 639-1.
pub fn valid_languages() -> Vec<(&'static str, &'static str)> {
    LANGUAGES
        .iter()
        .copied()
        .filter(|(c, _)| is_available(c))
        .collect()
}

/// The body of a regex character class matching the letters of `language`,
/// Latin letters, digits and spaces.
pub fn language_regex(language: &str) -> String {
    let latin = r"\u{00c0}-\u{00d6}\u{00d8}-\u{00f6}\u{00f8}-\u{00ff}\u{0100}-\u{024f}a-zA-Z0-9 ";
    match UNICODE_RANGES.iter().find(|(c, _)| *c == language) {
        Some((_, r)) => format!("{r}{latin}"),
        None => latin.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regexes_compile() {
        for (code, _) in LANGUAGES {
            let r = format!("[^{}]", language_regex(code));
            regex::Regex::new(&r).unwrap();
        }
    }

    #[test]
    fn lookups() {
        assert_eq!(normalize_language_code("ckb"), "ku");
        assert_eq!(language_name("de"), Some("German"));
        assert!(is_available("en"));
        assert!(valid_languages().iter().any(|(c, _)| *c == "zh"));
    }
}
