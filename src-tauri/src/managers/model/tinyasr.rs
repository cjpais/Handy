use super::{ModelInfo, ModelSource};

const REVISION: &str = "fe093cb214523821999dc66caca0a5ba0d87c07e";

// Filename stem, compressed MiB and SHA-256 at REVISION.
#[rustfmt::skip]
const PACKS: &[(&str, u64, &str)] = &[
    ("am", 35, "51a75b6df8bdc1b1d220015c5a9849499dfe63b8e1c59b7e9d4fa5777f6bb827"),
    ("ar", 30, "5fe1ead077de58c3ad899b9ca8f25bf64797872ca8f8a380d41a8ed927e8cbb4"),
    ("be", 35, "550c75a2e67f7d9a8f9a294a30d174ea3d4e6823035ce7905581f034c406f744"),
    ("bg-sr-hr-bs-sl-mk", 35, "633afa5ce0d5f8395bf340c40d74135e8c688e9039d7a29b2f3793ceb1fe55a9"),
    ("bn", 34, "acf676cdf33b97072f83224a5af7af105f1a4d86d7e448b6a4afc5d387cba791"),
    ("el", 34, "d3f8672c1908d2bcc34c92ee33b32ea89deea0c0e94559b923d5b4a7f3cc2361"),
    ("en-es-it-pt", 31, "7f2dcfcf16abd076769291aff538afa48ae08697c1ec69b90c7b9896f28b2e20"),
    ("en-fa", 29, "026ec5da9f9eede7619f2c18e1fe2766a389dd6368f998572d2edc7cb9e36411"),
    ("en-km", 29, "3c967ecf85208ef859f8610084df306b844f01a82f072aeda1413f960774d590"),
    ("en-ru-uk", 32, "5215d4e6c90b9c119f1267862d83833ba5b6ea9c28c5df4ebefe4265e26f2f53"),
    ("fa", 34, "aaec798b1752cac92070a21f76ade1eb5773d118990345006f92891978a81514"),
    ("fr-de", 31, "bad824503ae2250abab9004e36e863746e540209e01200a2294314e185a6b226"),
    ("gu-bn-pa-si-or-as", 37, "5199fb8981ed019731d7baa1b078043607814b9c10ee76f0ef741a4583d9c83d"),
    ("he", 36, "dcda824d137c690816796803af6dfccaab82beb3a1d9387e446803b12aa2d365"),
    ("hi-mr-ur", 30, "5f537351717b1770462a9d5b5c073e02a8f861b7610afcf517f7b7127cff3840"),
    ("hu-fi-et", 36, "1a9748a89206e1dd0d34111d36e9c26e6ce81118da9258287601adcaaebca353"),
    ("id-ms", 30, "6182c427226c7ac59e92690fb86cde8414eba8ecb41af1d048bfb19d0e552756"),
    ("ja", 37, "a45ae9ceefd835f445129186d305162ee40a2c7603b2c8bd762e4a51cbb303d7"),
    ("ka-hy", 35, "28977ea8f4dae34968e1bc8f717dc8c34773fdbad97e5991c4fa369e22e5d73b"),
    ("kk-ky", 36, "8cebf29c2f128fbbeed46a93681f47303dc80d0418a723671ba56fe2c2da1f06"),
    ("ko", 36, "90628502ceb88b0d06f7d47a0d01f2a2c5be7ff5df940050c8a58837396a24f0"),
    ("ku", 35, "9036cad19914bbdef6e57e75632c397bfea8a38fa2c247ac07098deb73e4b04a"),
    ("lt-lv", 35, "908d833e27a77289c20ff114b9567e45836d33eb7b79af037df649906b7d6991"),
    ("mn", 35, "4ad0c074a4996f2e7de27a96504b5967fb53dc218b1c701c7c7b34d87f50f295"),
    ("my", 34, "d0deec7b8c745e5f66424c3b98e745d300b0c5f881372a040216dfcbdffda7ce"),
    ("nl-sv-no-da-is-af", 37, "f3953e13b986071c11fc333ae6d9ca973fc0a67e9364fb5203e4ac7082e8d234"),
    ("pl-cs-sk", 30, "571550b959e5214de3d8426db75cf108eda63bb532795200c32f0838fbb91849"),
    ("ro-sq", 35, "3ded1e7a2330cf38ebabbf1521d90f91ab6f3c32fbf01be009910fc190546d91"),
    ("ta-te-kn-ml", 37, "650a602c38c3472f0edc7aed79419fa059dc1b8887dc2e49e2333503add04853"),
    ("tg", 35, "33eaf337b15c98673606e8865be06aa5847c329aed16fd623ac80cdf46592785"),
    ("th-lo", 35, "eb8454822468b5d6b84846cd51ad92b1714278d435cefb818f8b43de68916e5c"),
    ("tk", 35, "17c8a03f92f6a80f3d20536fea81b685b8fe801f7b2226c767cf0f27fb27c967"),
    ("tr-az", 30, "84120b4649fa4d0d44888ef149d03cac9e4cdfd895d3dd17739f07cc63c85f67"),
    ("tt-ba", 36, "ef115fb5378a2dfed47504c39383fb64a57561fdc417044e1732a2959b7feb7c"),
    ("uz", 33, "525696fb30a35ca5adb5615faec55553f451b9c2aa5401b33fa15bec2ae833b6"),
    ("vi", 35, "3181dd5e2382c447fb09e204b90dd43f5cf93d44dab32ee20bb2b162cee139bb"),
    ("yue", 38, "8e7cce5aed5c546930259bb7f0eb5073b72194c2a403775b5b30e00c32fec29e"),
    ("zh", 36, "5c381dab6ed388ac485c957835e3fe0d67edaebf00c98163b0666dabab478eea"),
];

pub(super) fn models() -> impl Iterator<Item = ModelInfo> {
    PACKS.iter().map(|&(pack, size_mb, sha)| {
        let filename = format!("{pack}.tzf.gz");
        // The Uzbek package also includes English.
        let codes = if pack == "uz" { "en-uz" } else { pack };
        let supported_languages: Vec<_> = codes.split('-').map(String::from).collect();
        ModelInfo {
            id: format!("tinyasr-{pack}"),
            name: format!("TinyASR · {}", codes.to_ascii_uppercase()),
            description: "INT4 · CPU · GPL-3.0-or-later".into(),
            source: ModelSource::Url {
                url: format!("https://raw.githubusercontent.com/dkaraush/tinyasr/{REVISION}/models/{filename}"),
                sha256: Some(sha.into()),
            },
            filename,
            size_mb,
            is_downloaded: false,
            is_downloading: false,
            partial_size: 0,
            accuracy_score: 0.0,
            speed_score: 0.0,
            supports_translation: false,
            is_recommended: false,
            supports_language_selection: supported_languages.len() > 1,
            supports_language_detection: supported_languages.len() > 1,
            supported_languages,
            is_custom: false,
            supports_streaming: true,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn packs_have_unique_ids_and_pinned_downloads() {
        let mut ids = HashSet::new();
        let mut files = HashSet::new();
        for model in models() {
            assert!(ids.insert(model.id));
            assert!(model.filename.ends_with(".tzf.gz"));
            let ModelSource::Url {
                url,
                sha256: Some(hash),
            } = model.source
            else {
                panic!("missing TinyASR source");
            };
            assert!(url.ends_with(&format!("/{REVISION}/models/{}", model.filename)));
            assert!(files.insert(model.filename));
            assert_eq!(hash.len(), 64);
            assert!(hash.bytes().all(|b| b.is_ascii_hexdigit()));
            assert_eq!(
                model.supports_language_detection,
                model.supported_languages.len() > 1
            );
        }
    }
}
