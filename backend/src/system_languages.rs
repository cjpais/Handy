//! OS preferred languages and the spoken-language / Chinese-script guesses made
//! from them, for onboarding and the settings migration.

use once_cell::sync::Lazy;

use crate::settings::ChineseScript;

/// How many languages a guess offers, before English rides along.
const MAX_GUESSED: usize = 3;

static LANGUAGES: Lazy<Vec<String>> = Lazy::new(|| sys_locale::get_locales().collect());

/// System Settings → Language & Region, most preferred first.
pub fn system_languages() -> &'static [String] {
    &LANGUAGES
}

pub fn log_system_languages() {
    log::info!("System languages: {:?}", system_languages());
}

/// Up to [`MAX_GUESSED`] picker languages from `tags`, deduplicated, plus English.
pub fn suggested_languages<'a>(tags: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut languages: Vec<String> = Vec::new();
    for language in tags.into_iter().map(crate::catalog::language_identity) {
        if languages.len() == MAX_GUESSED {
            break;
        }
        if crate::catalog::offers_language(&language) && !languages.contains(&language) {
            languages.push(language);
        }
    }
    if !languages.iter().any(|l| l == "en") {
        languages.push("en".to_string());
    }
    languages
}

/// The Chinese script the first Chinese tag names (`zh-Hant-US` →
/// Traditional), if any tag is Chinese.
pub fn suggested_chinese_script<'a>(
    tags: impl IntoIterator<Item = &'a str>,
) -> Option<ChineseScript> {
    tags.into_iter()
        .find_map(crate::chinese_script::chinese_script_for_locale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggests_offered_languages_in_order_with_english() {
        for (tags, languages) in [
            (vec!["en-US", "zh-Hant-US"], vec!["en", "zh"]),
            (vec!["zh-Hans-CN", "en-GB"], vec!["zh", "en"]),
            (vec!["yue-Hant-HK"], vec!["yue", "en"]),
            (vec!["en-US", "en-GB"], vec!["en"]),
            (
                vec!["de-DE", "nb-NO", "no", "fr-FR", "es-ES"],
                vec!["de", "nb", "fr", "en"],
            ),
            (vec!["xx-YY"], vec!["en"]),
            (vec![], vec!["en"]),
        ] {
            assert_eq!(suggested_languages(tags.clone()), languages, "{tags:?}");
        }
    }

    #[test]
    fn suggests_the_first_chinese_tags_script() {
        for (tags, script) in [
            (
                vec!["en-US", "zh-Hant-US"],
                Some(ChineseScript::TraditionalTw),
            ),
            (
                vec!["zh-Hans-CN", "zh-Hant-TW"],
                Some(ChineseScript::Simplified),
            ),
            (
                vec!["en-GB", "zh-Hant-HK"],
                Some(ChineseScript::TraditionalHk),
            ),
            (vec!["yue-Hant-HK"], Some(ChineseScript::TraditionalHk)),
            (vec!["en-US", "ja-JP"], None),
        ] {
            assert_eq!(suggested_chinese_script(tags.clone()), script, "{tags:?}");
        }
    }
}
