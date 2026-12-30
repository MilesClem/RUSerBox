//! API 29+ NDK selection of platform font faces and Noto CJK fallback with explicit weights.

#[cfg(target_os = "android")]
use std::{
    error::Error,
    ffi::{CStr, CString, OsStr},
    fmt,
    fs::File,
    io::{self, Read},
    os::unix::ffi::OsStrExt,
    path::PathBuf,
    ptr::NonNull,
    sync::atomic::{AtomicU8, Ordering},
};

#[cfg(target_os = "android")]
use ndk_sys as ndk;
#[cfg(target_os = "android")]
use ruserbox_fonts::{FontData, FontError, FontFace, MAX_RUN_BYTES, Tag};

pub const WEIGHT_REGULAR: u16 = 400;
pub const WEIGHT_BOLD: u16 = 700;

const LOCALES_ZH_HANS: &[&str] = &["zh-Hans", "zh-CN", "zh-SG", "zh-Hant", "ja", "ko"];
const LOCALES_ZH_HANT: &[&str] = &["zh-Hant", "zh-TW", "zh-HK", "zh-Hans", "ja", "ko"];
const LOCALES_JA: &[&str] = &["ja", "zh-Hans", "zh-Hant", "ko"];
const LOCALES_KO: &[&str] = &["ko", "zh-Hans", "ja", "zh-Hant"];

#[cfg(target_os = "android")]
static CJK_LOCALE_PROFILE: AtomicU8 = AtomicU8::new(0);

/// Resolves the ordered CJK BCP 47 locale preference list from Android language/country tags.
pub fn cjk_locale_priority(
    language: Option<&str>,
    country: Option<&str>,
) -> &'static [&'static str] {
    match language.map(str::to_ascii_lowercase).as_deref() {
        Some("ja") => LOCALES_JA,
        Some("ko") => LOCALES_KO,
        Some("zh") => match country.map(str::to_ascii_uppercase).as_deref() {
            Some("TW" | "HK" | "MO") => LOCALES_ZH_HANT,
            _ => LOCALES_ZH_HANS,
        },
        _ => LOCALES_ZH_HANS,
    }
}

#[cfg(target_os = "android")]
pub(crate) fn set_preferred_cjk_locales(
    app: &android_activity::AndroidApp,
) -> &'static [&'static str] {
    let config = app.config();
    let lang = config.language();
    let country = config.country();
    let locales = cjk_locale_priority(lang.as_deref(), country.as_deref());
    let code = if std::ptr::eq(locales, LOCALES_ZH_HANT) {
        1
    } else if std::ptr::eq(locales, LOCALES_JA) {
        2
    } else if std::ptr::eq(locales, LOCALES_KO) {
        3
    } else {
        0
    };
    CJK_LOCALE_PROFILE.store(code, Ordering::Relaxed);
    locales
}

#[cfg(target_os = "android")]
pub(crate) fn preferred_cjk_locales() -> &'static [&'static str] {
    match CJK_LOCALE_PROFILE.load(Ordering::Relaxed) {
        1 => LOCALES_ZH_HANT,
        2 => LOCALES_JA,
        3 => LOCALES_KO,
        _ => LOCALES_ZH_HANS,
    }
}

/// Returns true when a cluster contains Han ideographs, Kana, Hangul, Bopomofo,
/// or CJK punctuation/fullwidth forms that should prefer Noto CJK.
pub fn is_cjk_cluster(text: &str) -> bool {
    text.chars().any(|ch| {
        matches!(
            ch as u32,
            0x2E80..=0x2FFF
                | 0x3000..=0x30FF
                | 0x3100..=0x31FF
                | 0x3200..=0x4DBF
                | 0x4E00..=0x9FFF
                | 0xA960..=0xA97F
                | 0xAC00..=0xD7FF
                | 0xF900..=0xFAFF
                | 0xFE30..=0xFE4F
                | 0xFF00..=0xFFEF
                | 0x20000..=0x323AF
        )
    })
}

/// Scores a system font face as a Noto CJK fallback for `target_weight` and `preferred_locales`.
/// Returns `None` if the face is not a Noto CJK font.
pub fn noto_cjk_score(
    file_name: &str,
    locale: Option<&str>,
    weight: u16,
    italic: bool,
    has_wght_axis: bool,
    target_weight: u16,
    preferred_locales: &[&str],
) -> Option<i32> {
    let lower = file_name.to_ascii_lowercase();
    if !lower.contains("noto") {
        return None;
    }
    let is_cjk = lower.contains("cjk")
        || lower.contains("sanssc")
        || lower.contains("sanstc")
        || lower.contains("sanshk")
        || lower.contains("sansjp")
        || lower.contains("sanskr")
        || lower.contains("serifsc")
        || lower.contains("seriftc")
        || lower.contains("serifjp")
        || lower.contains("serifkr")
        || lower.contains("hans")
        || lower.contains("hant");
    if !is_cjk {
        return None;
    }

    // Prefer Noto Sans CJK over Noto Serif CJK for clean UI & monospace terminal alignment.
    let mut score = if lower.contains("sans") {
        400
    } else if lower.contains("serif") {
        100
    } else {
        200
    };

    if !italic {
        score += 200;
    }

    // Score locale affinity from NDK locale tag first, then filename hints.
    if let Some(tag) = locale {
        let tag_lower = tag.to_ascii_lowercase();
        for (rank, pref) in preferred_locales.iter().enumerate() {
            let pref_lower = pref.to_ascii_lowercase();
            if tag_lower.contains(&pref_lower)
                || (pref_lower == "zh-hans" && tag_lower.contains("zh-cn"))
                || (pref_lower == "zh-hant"
                    && (tag_lower.contains("zh-tw") || tag_lower.contains("zh-hk")))
            {
                score += 320 - (rank as i32 * 45);
                break;
            }
        }
    } else {
        for (rank, pref) in preferred_locales.iter().enumerate() {
            let matched = match *pref {
                "zh-Hans" | "zh-CN" | "zh-SG" => lower.contains("sc") || lower.contains("hans"),
                "zh-Hant" | "zh-TW" => lower.contains("tc") || lower.contains("hant"),
                "zh-HK" => lower.contains("hk"),
                "ja" => lower.contains("jp"),
                "ko" => lower.contains("kr"),
                _ => false,
            };
            if matched {
                score += 240 - (rank as i32 * 40);
                break;
            }
        }
    }

    // Weight scoring: exact static weight wins; variable `wght` axis scores high for any target.
    let weight_diff = weight.abs_diff(target_weight) as i32;
    if weight_diff == 0 {
        score += 260;
    } else if has_wght_axis || lower.contains("-vf") || lower.contains("variable") {
        score += 220;
    } else {
        score += (200 - weight_diff / 2).max(0);
    }

    Some(score)
}

#[cfg(target_os = "android")]
const MAX_FONT_BYTES: u64 = 128 * 1024 * 1024;
#[cfg(target_os = "android")]
const MAX_VARIATION_AXES: u32 = 256;

/// Owned face metadata remains valid after Android releases the NDK font handle.
#[cfg(target_os = "android")]
#[derive(Clone, Debug, PartialEq)]
pub struct AndroidFont {
    path: PathBuf,
    pub collection_index: u32,
    pub variations: Vec<(Tag, f32)>,
    pub weight: u16,
    pub italic: bool,
    pub locale: Option<String>,
}

#[cfg(target_os = "android")]
impl AndroidFont {
    /// Run on a CPU worker. The font face keeps the source bytes alive.
    pub fn load(&self) -> Result<FontFace, AndroidFontError> {
        let (bytes, _) = self.read_limited(MAX_FONT_BYTES as usize)?;
        self.face(bytes)
    }

    pub(crate) fn path(&self) -> &std::path::Path {
        &self.path
    }

    pub(crate) fn same_face(&self, other: &Self) -> bool {
        self.path == other.path
            && self.collection_index == other.collection_index
            && self.variations == other.variations
    }

    pub(crate) fn with_target_weight(mut self, target_weight: u16) -> Self {
        let wght = Tag::new(b"wght");
        if let Some((_, value)) = self.variations.iter_mut().find(|(tag, _)| *tag == wght) {
            *value = f32::from(target_weight);
        } else {
            self.variations.push((wght, f32::from(target_weight)));
        }
        self.weight = target_weight;
        self
    }

    pub(crate) fn read_limited(&self, limit: usize) -> Result<(FontData, usize), AndroidFontError> {
        let limit = (limit as u64).min(MAX_FONT_BYTES);
        let mut bytes = Vec::new();
        File::open(&self.path)?
            .take(limit + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit {
            return Err(AndroidFontError::Size);
        }
        let size = bytes.len();
        Ok((bytes.into(), size))
    }

    pub(crate) fn read_vec_limited(&self, limit: usize) -> Result<Vec<u8>, AndroidFontError> {
        let limit = (limit as u64).min(MAX_FONT_BYTES);
        let mut bytes = Vec::new();
        File::open(&self.path)?
            .take(limit + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit {
            return Err(AndroidFontError::Size);
        }
        Ok(bytes)
    }

    pub(crate) fn face(&self, bytes: FontData) -> Result<FontFace, AndroidFontError> {
        let face = FontFace::new(bytes, self.collection_index)?;
        Ok(face.with_variations(&self.variations)?)
    }
}

/// Finds the best installed Android system Noto CJK face for `target_weight` and `preferred_locales`,
/// configuring the `wght` variation coordinate to `target_weight`.
#[cfg(target_os = "android")]
pub(crate) fn find_noto_cjk(target_weight: u16, preferred_locales: &[&str]) -> Option<AndroidFont> {
    let wght = Tag::new(b"wght");
    let mut best: Option<(i32, AndroidFont)> = None;
    let fonts = SystemFonts::open().ok()?;
    for entry in fonts.flatten() {
        let Some(name) = entry.path().file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let has_wght = entry.variations.iter().any(|(tag, _)| *tag == wght);
        let Some(score) = noto_cjk_score(
            name,
            entry.locale.as_deref(),
            entry.weight,
            entry.italic,
            has_wght,
            target_weight,
            preferred_locales,
        ) else {
            continue;
        };
        if best
            .as_ref()
            .is_none_or(|(best_score, _)| score > *best_score)
        {
            best = Some((score, entry));
        }
    }
    best.map(|(_, font)| font.with_target_weight(target_weight))
}

#[cfg(target_os = "android")]
struct NdkFont(NonNull<ndk::AFont>);

#[cfg(target_os = "android")]
impl NdkFont {
    fn metadata(&self) -> Result<AndroidFont, AndroidFontError> {
        // All strings and axes are copied while the owned font handle is live.
        unsafe {
            let font = self.0.as_ptr();
            let path = ndk::AFont_getFontFilePath(font);
            if path.is_null() {
                return Err(AndroidFontError::Metadata);
            }
            let path = PathBuf::from(OsStr::from_bytes(CStr::from_ptr(path).to_bytes()));
            let collection_index = ndk::AFont_getCollectionIndex(font)
                .try_into()
                .map_err(|_| AndroidFontError::Metadata)?;
            let axes: u32 = ndk::AFont_getAxisCount(font)
                .try_into()
                .map_err(|_| AndroidFontError::Metadata)?;
            if !path.is_absolute() || axes > MAX_VARIATION_AXES {
                return Err(AndroidFontError::Metadata);
            }
            let mut variations = Vec::with_capacity(axes as usize);
            for axis in 0..axes {
                let tag = Tag::new(&ndk::AFont_getAxisTag(font, axis).to_be_bytes());
                let value = ndk::AFont_getAxisValue(font, axis);
                if !value.is_finite() {
                    return Err(AndroidFontError::Metadata);
                }
                variations.push((tag, value));
            }
            let locale = ndk::AFont_getLocale(font);
            let locale = if locale.is_null() {
                None
            } else {
                Some(CStr::from_ptr(locale).to_string_lossy().into_owned())
            };
            Ok(AndroidFont {
                path,
                collection_index,
                variations,
                weight: ndk::AFont_getWeight(font),
                italic: ndk::AFont_isItalic(font),
                locale,
            })
        }
    }
}

#[cfg(target_os = "android")]
impl Drop for NdkFont {
    fn drop(&mut self) {
        // This handle belongs to the iterator result or matcher result.
        unsafe { ndk::AFont_close(self.0.as_ptr()) }
    }
}

/// Lazily enumerates the device's installed system font faces.
#[cfg(target_os = "android")]
pub struct SystemFonts(NonNull<ndk::ASystemFontIterator>);

#[cfg(target_os = "android")]
impl SystemFonts {
    pub fn open() -> Result<Self, AndroidFontError> {
        // The NDK returns an owned iterator or null.
        NonNull::new(unsafe { ndk::ASystemFontIterator_open() })
            .map(Self)
            .ok_or(AndroidFontError::Unavailable)
    }
}

#[cfg(target_os = "android")]
impl Iterator for SystemFonts {
    type Item = Result<AndroidFont, AndroidFontError>;

    fn next(&mut self) -> Option<Self::Item> {
        // The iterator is valid and exclusively borrowed for the call.
        let font = NonNull::new(unsafe { ndk::ASystemFontIterator_next(self.0.as_ptr()) })?;
        Some(NdkFont(font).metadata())
    }
}

#[cfg(target_os = "android")]
impl Drop for SystemFonts {
    fn drop(&mut self) {
        unsafe { ndk::ASystemFontIterator_close(self.0.as_ptr()) }
    }
}

/// Resolves an entire grapheme supplied by the terminal or shaping caller.
#[cfg(target_os = "android")]
pub struct FontMatcher(NonNull<ndk::AFontMatcher>);

#[cfg(target_os = "android")]
impl FontMatcher {
    /// Locales are the caller's comma-separated BCP 47 preference list.
    pub fn new(weight: u16, italic: bool, locales: Option<&str>) -> Result<Self, AndroidFontError> {
        if weight > 1000 || locales.is_some_and(|tags| tags.len() > 256) {
            return Err(AndroidFontError::Input);
        }
        let locales = locales
            .map(CString::new)
            .transpose()
            .map_err(|_| AndroidFontError::Input)?;
        // The native matcher copies configuration from the caller's buffers.
        unsafe {
            let matcher =
                NonNull::new(ndk::AFontMatcher_create()).ok_or(AndroidFontError::Unavailable)?;
            ndk::AFontMatcher_setStyle(matcher.as_ptr(), weight, italic);
            if let Some(locales) = locales {
                ndk::AFontMatcher_setLocales(matcher.as_ptr(), locales.as_ptr());
            }
            Ok(Self(matcher))
        }
    }

    /// Returns the platform's candidate only if one face covers the entire NDK
    /// run. The shaping caller still verifies the candidate's glyph coverage.
    pub fn match_cluster(
        &mut self,
        cluster: &str,
    ) -> Result<Option<AndroidFont>, AndroidFontError> {
        if cluster.is_empty() || cluster.len() > MAX_RUN_BYTES {
            return Err(AndroidFontError::Input);
        }
        let utf16: Vec<u16> = cluster.encode_utf16().collect();
        let len = utf16.len() as u32;
        let mut matched = 0;
        // The NDK diagnoses run length in UTF-16 code units and returns an owned font.
        let font = unsafe {
            ndk::AFontMatcher_match(
                self.0.as_ptr(),
                c"monospace".as_ptr(),
                utf16.as_ptr(),
                len,
                &mut matched,
            )
        };
        let font = NdkFont(NonNull::new(font).ok_or(AndroidFontError::Unavailable)?);
        if matched == len {
            Ok(Some(font.metadata()?))
        } else {
            Ok(None)
        }
    }
}

#[cfg(target_os = "android")]
impl Drop for FontMatcher {
    fn drop(&mut self) {
        unsafe { ndk::AFontMatcher_destroy(self.0.as_ptr()) }
    }
}

#[cfg(target_os = "android")]
#[derive(Debug)]
pub enum AndroidFontError {
    Unavailable,
    Input,
    Metadata,
    Size,
    Io(io::Error),
    Font(FontError),
}

#[cfg(target_os = "android")]
impl fmt::Display for AndroidFontError {
    fn fmt(&self, fmt: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => fmt.write_str("Android font service unavailable"),
            Self::Input => fmt.write_str("Android font matcher input is invalid"),
            Self::Metadata => fmt.write_str("Android returned invalid font metadata"),
            Self::Size => fmt.write_str("Android font exceeds the file size limit"),
            Self::Io(err) => write!(fmt, "Android font read failed: {err}"),
            Self::Font(err) => write!(fmt, "Android font could not be loaded: {err}"),
        }
    }
}

#[cfg(target_os = "android")]
impl Error for AndroidFontError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Font(error) => Some(error),
            _ => None,
        }
    }
}

#[cfg(target_os = "android")]
impl From<io::Error> for AndroidFontError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

#[cfg(target_os = "android")]
impl From<FontError> for AndroidFontError {
    fn from(value: FontError) -> Self {
        Self::Font(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_noto_sans_cjk_with_matching_locale_and_weight() {
        let locales = cjk_locale_priority(Some("zh"), Some("CN"));
        assert_eq!(locales[0], "zh-Hans");

        let sans_sc = noto_cjk_score(
            "NotoSansCJK-Regular.ttc",
            Some("zh-Hans"),
            400,
            false,
            true,
            WEIGHT_REGULAR,
            locales,
        )
        .unwrap();
        let sans_jp = noto_cjk_score(
            "NotoSansCJK-Regular.ttc",
            Some("ja"),
            400,
            false,
            true,
            WEIGHT_REGULAR,
            locales,
        )
        .unwrap();
        let serif_sc = noto_cjk_score(
            "NotoSerifCJK-Regular.ttc",
            Some("zh-Hans"),
            400,
            false,
            false,
            WEIGHT_REGULAR,
            locales,
        )
        .unwrap();
        assert!(sans_sc > sans_jp);
        assert!(sans_sc > serif_sc);
        assert!(
            noto_cjk_score("Roboto-Regular.ttf", None, 400, false, true, 400, locales).is_none()
        );

        let bold_static = noto_cjk_score(
            "NotoSansCJK-Bold.ttc",
            Some("zh-Hans"),
            700,
            false,
            false,
            WEIGHT_BOLD,
            locales,
        )
        .unwrap();
        let regular_static = noto_cjk_score(
            "NotoSansCJK-Regular.ttc",
            Some("zh-Hans"),
            400,
            false,
            false,
            WEIGHT_BOLD,
            locales,
        )
        .unwrap();
        assert!(bold_static > regular_static);
    }

    #[test]
    fn detects_cjk_clusters_and_locale_variants() {
        assert!(is_cjk_cluster("中"));
        assert!(is_cjk_cluster("あ"));
        assert!(is_cjk_cluster("한"));
        assert!(is_cjk_cluster("，"));
        assert!(!is_cjk_cluster("A"));
        assert!(!is_cjk_cluster("─"));
        assert_eq!(cjk_locale_priority(Some("zh"), Some("TW"))[0], "zh-Hant");
        assert_eq!(cjk_locale_priority(Some("ja"), Some("JP"))[0], "ja");
        assert_eq!(cjk_locale_priority(Some("ko"), Some("KR"))[0], "ko");
    }
}
