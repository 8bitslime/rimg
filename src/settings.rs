//! Preferences kept between runs, in a small `key=value` file in the OS's
//! config directory. Unknown keys and bad values are ignored.

use std::path::PathBuf;
use std::{env, fs};

use crate::render::{self, Background};

#[derive(Clone, Copy)]
pub struct Settings {
    pub background: Background,
    /// The color the Solid Color background uses, kept while another background is selected.
    pub solid_color: u32,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { background: Background::default(), solid_color: render::BACKGROUND }
    }
}

impl Settings {
    /// Reads the saved settings; anything missing or unreadable keeps its default.
    pub fn load() -> Settings {
        let mut settings = Settings::default();
        let Some(contents) = path().and_then(|p| fs::read_to_string(p).ok()) else { return settings };
        let mut style = "";
        for line in contents.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            match (key.trim(), value.trim()) {
                ("background", value) => style = value,
                ("solid-color", value) => {
                    if let Ok(color) = u32::from_str_radix(value, 16)
                        && color <= 0xffffff
                    {
                        settings.solid_color = color;
                    }
                }
                _ => {}
            }
        }
        settings.background = match style {
            "checkered-dark" => Background::CheckeredDark,
            "checkered-light" => Background::CheckeredLight,
            "solid" => Background::Solid(settings.solid_color),
            _ => settings.background,
        };
        settings
    }

    pub fn save(&self) {
        let Some(path) = path() else { return };
        let style = match self.background {
            Background::CheckeredDark => "checkered-dark",
            Background::CheckeredLight => "checkered-light",
            Background::Solid(_) => "solid",
        };
        let contents = format!("background={style}\nsolid-color={:06x}\n", self.solid_color);
        // Write a copy and rename it over the original, so another rimg reading
        // the file never sees half of it.
        let temp = path.with_extension("tmp");
        let result = fs::create_dir_all(path.parent().unwrap())
            .and_then(|()| fs::write(&temp, contents))
            .and_then(|()| fs::rename(&temp, &path));
        if let Err(e) = result {
            eprintln!("rimg: couldn't save settings to {}: {e}", path.display());
        }
    }
}

/// `rimg/settings` in the per-user config directory.
fn path() -> Option<PathBuf> {
    #[cfg(windows)]
    let dir = env::var_os("APPDATA").map(PathBuf::from);
    #[cfg(target_os = "macos")]
    let dir = env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support"));
    #[cfg(all(unix, not(target_os = "macos")))]
    let dir = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")));
    Some(dir?.join("rimg").join("settings"))
}
