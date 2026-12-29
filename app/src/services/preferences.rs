//! Versioned appearance settings in the encrypted client repository.

use ruserbox_storage::{ClientStore, Setting};
use toml_edit::{Document, Item, Table};

use crate::theme::{Accent, Contrast, Family, Mode, Theme};

#[cfg(target_os = "android")]
pub(super) mod app_lock {
    use ruserbox_storage::{ClientStore, Setting};
    use toml_edit::{Document, Item};

    const NAME: &str = "app_lock";
    const VERSION: i64 = 1;
    const MAX_BYTES: usize = 64;

    pub(crate) fn load(store: &ClientStore) -> Result<bool, String> {
        let Some(record) = store.setting(NAME).map_err(storage_error)? else {
            return Ok(false);
        };
        if record.toml.len() > MAX_BYTES {
            return Err("App lock configuration exceeds its size limit".into());
        }
        let document =
            Document::parse(&record.toml).map_err(|_| "Invalid app lock configuration")?;
        let fields = document.as_table();
        if fields.get("version").and_then(Item::as_integer) != Some(VERSION) {
            return Err("Unsupported app lock configuration version".into());
        }
        if fields.len() != 2 {
            return Err("Invalid app lock configuration fields".into());
        }
        fields
            .get("enabled")
            .and_then(Item::as_bool)
            .ok_or_else(|| "Invalid app lock policy".into())
    }

    pub(crate) fn save(store: &ClientStore, enabled: bool) -> Result<(), String> {
        // Protect unavailable or unsupported settings from replacement.
        load(store)?;
        store
            .put_setting(
                NAME,
                &Setting {
                    toml: format!("version = {VERSION}\nenabled = {enabled}\n"),
                    updated_at: crate::services::timestamp_millis()?,
                },
            )
            .map_err(storage_error)
    }

    fn storage_error(error: ruserbox_storage::Error) -> String {
        format!("App lock storage: {error}")
    }
}

#[cfg(target_os = "android")]
pub(super) mod terminal_font {
    use ruserbox_storage::{ClientStore, Setting};
    use toml_edit::{Document, Item};

    use crate::services::terminal::font::{FontProfile, TerminalFont};

    const NAME: &str = "terminal_font";
    const VERSION: i64 = 1;
    const MAX_BYTES: usize = 256;

    pub(crate) fn load(store: &ClientStore) -> Result<FontProfile, String> {
        match store.setting(NAME).map_err(storage_error)? {
            Some(record) => decode(&record.toml).map_err(str::to_owned),
            None => Ok(FontProfile::default()),
        }
    }

    pub(crate) fn save(store: &ClientStore, profile: FontProfile) -> Result<(), String> {
        // An unrecognized stored schema must survive application downgrades.
        load(store)?;
        if !FontProfile::SIZE_RANGE.contains(&profile.size) {
            return Err("Terminal font size is out of range".into());
        }
        let family = match profile.family {
            TerminalFont::Hack => "hack",
        };
        store
            .put_setting(
                NAME,
                &Setting {
                    toml: format!(
                        "version = {VERSION}\nfamily = \"{family}\"\nsize = {}\n",
                        profile.size
                    ),
                    updated_at: crate::services::timestamp_millis()?,
                },
            )
            .map_err(storage_error)
    }

    fn decode(input: &str) -> Result<FontProfile, &'static str> {
        if input.len() > MAX_BYTES {
            return Err("Terminal font settings exceed their size limit");
        }
        let document = Document::parse(input).map_err(|_| "Invalid terminal font settings")?;
        let values = document.as_table();
        if values.get("version").and_then(Item::as_integer) != Some(VERSION) {
            return Err("Unsupported terminal font settings version");
        }
        if values.len() != 3 {
            return Err("Invalid terminal font settings fields");
        }
        let family = match values.get("family").and_then(Item::as_str) {
            Some("hack") => TerminalFont::Hack,
            _ => return Err("Invalid terminal font family"),
        };
        let size = values
            .get("size")
            .and_then(Item::as_integer)
            .and_then(|size| u8::try_from(size).ok())
            .filter(|size| FontProfile::SIZE_RANGE.contains(size))
            .ok_or("Terminal font size is out of range")?;
        Ok(FontProfile { family, size })
    }

    fn storage_error(error: ruserbox_storage::Error) -> String {
        format!("Terminal font storage: {error}")
    }
}

const APPEARANCE: &str = "appearance";
const VERSION: i64 = 1;
const MAX_BYTES: usize = 1024;
const MODES: [(&str, Mode); 3] = [
    ("system", Mode::System),
    ("light", Mode::Light),
    ("dark", Mode::Dark),
];
const FAMILIES: [(&str, Family); 2] = [
    ("gruvbox", Family::Gruvbox),
    ("gruvbox_material", Family::Material),
];
const CONTRASTS: [(&str, Contrast); 3] = [
    ("hard", Contrast::Hard),
    ("medium", Contrast::Medium),
    ("soft", Contrast::Soft),
];
const ACCENTS: [(&str, Accent); 2] = [("green", Accent::Green), ("blue", Accent::Blue)];

pub(super) fn load(store: &ClientStore) -> Result<Theme, String> {
    match store.setting(APPEARANCE).map_err(storage_error)? {
        None => Ok(Theme::default()),
        Some(record) => decode(&record.toml).map_err(str::to_owned),
    }
}

pub(super) fn save(store: &ClientStore, theme: Theme) -> Result<(), String> {
    // Preserve records whose schema this build cannot read.
    load(store)?;
    store
        .put_setting(
            APPEARANCE,
            &Setting {
                toml: encode(theme),
                updated_at: super::timestamp_millis()?,
            },
        )
        .map_err(storage_error)
}

pub(super) fn decode(input: &str) -> Result<Theme, &'static str> {
    if input.len() > MAX_BYTES {
        return Err("Appearance settings exceed the size limit");
    }
    let document =
        Document::parse(input).map_err(|_| "Appearance settings contain invalid TOML")?;
    let values = document.as_table();
    let version = values.get("version").and_then(Item::as_integer);
    if version != Some(VERSION) {
        return Err("Unsupported appearance settings version");
    }
    if values.len() != 5 {
        return Err("Appearance settings contain invalid fields");
    }
    Ok(Theme {
        mode: read_variant(values, "mode", MODES).ok_or("Invalid appearance mode")?,
        family: read_variant(values, "family", FAMILIES).ok_or("Invalid appearance family")?,
        contrast: read_variant(values, "contrast", CONTRASTS)
            .ok_or("Invalid appearance contrast")?,
        accent: read_variant(values, "accent", ACCENTS).ok_or("Invalid appearance accent")?,
    })
}

fn read_variant<T: Copy, const N: usize>(
    table: &Table,
    field: &str,
    variants: [(&str, T); N],
) -> Option<T> {
    let name = table.get(field)?.as_str()?;
    variants
        .into_iter()
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value)
}

fn variant_name<T: PartialEq, const N: usize>(
    value: T,
    variants: [(&'static str, T); N],
) -> &'static str {
    variants
        .into_iter()
        .find(|(_, option)| *option == value)
        .expect("theme variant has a TOML name")
        .0
}

fn encode(theme: Theme) -> String {
    let mode = variant_name(theme.mode, MODES);
    let family = variant_name(theme.family, FAMILIES);
    let contrast = variant_name(theme.contrast, CONTRASTS);
    let accent = variant_name(theme.accent, ACCENTS);
    format!(
        "version = {VERSION}\nmode = \"{mode}\"\nfamily = \"{family}\"\ncontrast = \"{contrast}\"\naccent = \"{accent}\"\n"
    )
}

fn storage_error(error: ruserbox_storage::Error) -> String {
    format!("Appearance storage: {error}")
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::services::openssh_tests::TestDevice;

    #[test]
    fn supported_theme_options_round_trip_as_named_toml_variants() {
        for (_, mode) in MODES {
            for (_, family) in FAMILIES {
                for (_, contrast) in CONTRASTS {
                    for (_, accent) in ACCENTS {
                        let theme = Theme {
                            mode,
                            family,
                            contrast,
                            accent,
                        };
                        assert_eq!(decode(&encode(theme)), Ok(theme));
                    }
                }
            }
        }
        let encoded = encode(Theme::default());
        assert!(encoded.contains("mode = \"system\""));
        assert!(decode(&encoded.replace("system", "automatic")).is_err());
        assert!(decode(&(encoded + "extra = true\n")).is_err());
    }

    #[test]
    fn saved_appearance_survives_reopen_and_future_records_survive_a_refused_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client.redb");
        let provider = TestDevice::default();
        let theme = Theme {
            mode: Mode::Dark,
            family: Family::Gruvbox,
            ..Default::default()
        };
        {
            let store = ClientStore::create(&path, &provider).unwrap();
            assert_eq!(load(&store).unwrap(), Theme::default());
            save(&store, theme).unwrap();
        }
        let store = ClientStore::open(&path, &provider).unwrap();
        assert_eq!(load(&store).unwrap(), theme);
        let future = Setting {
            toml: "version = 2\nextra = true\n".to_owned(),
            updated_at: 123,
        };
        store.put_setting(APPEARANCE, &future).unwrap();
        assert!(save(&store, Theme::default()).is_err());
        let after = store.setting(APPEARANCE).unwrap().unwrap();
        assert_eq!(
            (after.updated_at, after.toml),
            (future.updated_at, future.toml)
        );
    }
}
