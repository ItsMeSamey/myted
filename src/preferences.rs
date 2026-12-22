use serde::{Deserialize, Serialize};
use serde_json::Value;

#[repr(C)]
#[derive(Clone, Copy, Serialize, Deserialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Preferences {
    pub font_size: i32,
    pub dark: bool,
    pub system_title: bool,
    pub line_numbers: bool,
    pub wrap: bool,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            font_size: 10,
            dark: true,
            system_title: false,
            line_numbers: true,
            wrap: true,
        }
    }
}
impl Preferences {
    pub fn load(root: &Value) -> Self {
        let mut prefs = Self::default();
        if let Some(size) = root["fontSize"].as_i64() {
            prefs.font_size = size.clamp(7, 40) as i32
        }
        for (key, field) in [
            ("dark", &mut prefs.dark),
            ("systemTitle", &mut prefs.system_title),
            ("lineNumbers", &mut prefs.line_numbers),
            ("wrap", &mut prefs.wrap),
        ] {
            if let Some(v) = root[key].as_bool() {
                *field = v
            }
        }
        prefs
    }
    pub fn change(&mut self, action: &str, value: bool) {
        match action {
            "larger" => self.font_size = (self.font_size + 1).min(40),
            "smaller" => self.font_size = (self.font_size - 1).max(7),
            "reset" => self.font_size = Self::default().font_size,
            "dark" => self.dark = value,
            "systemTitle" => self.system_title = value,
            "lineNumbers" => self.line_numbers = value,
            "wrap" => self.wrap = value,
            _ => (),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preferences_round_trip() {
        let mut p = Preferences::load(&serde_json::json!({"fontSize":200,"dark":false,"wrap":0}));
        assert_eq!(p.font_size, 40);
        assert!(p.wrap);
        p.change("reset", true);
        p.change("systemTitle", true);
        assert_eq!(Preferences::load(&serde_json::to_value(p).unwrap()), p);
    }
}
